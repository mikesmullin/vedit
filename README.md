# Video Editor

Cut a single MP4 with a pair of DJ jog wheels. Spin the left wheel to find a scene, use the right wheel to hear and see individual frames, then tap **Space** at each end of the section you want to remove. Press **P** to hear the join before exporting.

VEdit is a Rust desktop editor built for the Hercules DJControl Starlight. A keyboard and mouse work on their own. The original recording stays untouched.

https://github.com/user-attachments/assets/97cdd569-9067-4034-9b7d-a0dca387fa21

## Install and run

On Arch Linux, install the build and playback dependencies, then run Cargo from the repository root.

```sh
sudo pacman -S --needed rust pkgconf sdl2-compat libjpeg-turbo alsa-lib libpulse ffmpeg
cargo install --path . --locked
vedit recording.mp4
```

Connect the controller before launching VEdit. If you prefer to run from the checkout, use `cargo run --release --locked -- recording.mp4`.

The Linux build uses SDL2 for the window, TurboJPEG for preview frames, ALSA for MIDI, and PulseAudio or PipeWire-Pulse for sound. Keep `ffmpeg` and `ffprobe` on your PATH. The tested setup uses FFmpeg 9 with MJPEG, libx264, and AAC support.

## Make your first cut

1. **Find the start.** Jog to the first unwanted frame. Press **Space** or **Cue**. You can also press **Space** during playback to pause and start a range at the current frame. A yellow flag shows the starting frame.
2. **Find the end.** Jog to the first frame you want to keep after the cut. Press **Space** or **Cue** again. Repeat for each section.
3. **Check the join.** Jog back a little and press **P**. Playback skips the marked picture and sound together. Pause to jog through the original material again.
4. **Save your work.** Press **S** to save the editing session. Reopen the same MP4 to resume.
5. **Render the video.** Once the cache says **READY**, press **E** or **Sync**. Wait for the saved filename before quitting.

Frame numbers start at zero. Marking **F 55** through **F 57** removes frames 55 and 56. Frame 57 is the first frame after the cut. To include the final frame of the recording, use **End** once the cache is ready.

You can mark either direction. Overlapping ranges merge during preview and export. To change one, pause, jog inside it, and press **R**. If several marks cover that frame, VEdit removes the newest one. **U** restores it.

## Controls

| Action | Keyboard or mouse | Starlight |
|---|---|---|
| Jog 1 frame | ← / → or H / L | Right wheel |
| Jog 10 frames | Shift + ← / → or Shift + H / L | Left wheel |
| Jog 100 frames | Scroll up to advance, down to rewind | |
| Zoom around the playhead | Ctrl + scroll | Ctrl + either wheel |
| Fit the whole recording | Top-row 0 | |
| Jump to the start or end of available footage | Home / End | |
| Jump to the first or last picture | Numpad 0 / 9 | |
| Jump to 1/9 through 8/9 of the available frames | Numpad 1–8 | |
| Seek while keeping the current playback state | Left-click the waveform or timeline | |
| Pause, scrub, and select a range in blue | Left-drag the waveform or timeline | |
| Mark both ends of the blue selection | Space | |
| Clear the blue selection | Left-click anywhere | |
| Begin or finish a range | Space | Cue on either deck |
| Preview or pause | P or Enter | Play on either deck |
| Set preview speed to 1×, 2×, 3×, or 4× | Top-row 1–4 | |
| Slow down or speed up by 0.25× | Ctrl + − / Ctrl + + | |
| Pause and step one source frame backward or forward | `,` / `.` | |
| Cancel an unfinished range | Esc | |
| Remove the mark under the playhead | R | |
| Cancel a pending mark or undo the last edit | U or Backspace | |
| Save the session | S | |
| Export an MP4 | E | Sync on either deck |
| Quit without saving further changes | Q | |

**Preview speed** starts at 1× and stays selected across pauses. The header shows the current speed. Ctrl + − and Ctrl + + stop at 0× and 10× without wrapping. Ctrl + = also speeds up playback. At 0×, **HOLD** freezes the picture and silences the audio. Raise the speed to continue. Speed changes affect only preview playback and leave the exported video unchanged.

**Numpad jumps** use the number of source frames cached so far. For keys 1–8, VEdit rounds `frame_count × digit / 9` down to a whole frame. For example, with 900 frames, Numpad 6 jumps to frame 600 and Numpad 9 jumps to frame 899.

**Mouse selection** works in either direction. Click to seek and continue at the current speed if playing. Drag to pause and preview the frame under the pointer. Release to leave a blue selection on the timeline. The selection alone has no effect on playback, saved cuts, or export.

Press **Space** once to mark both ends of the selection. The earlier frame is included and the later frame is excluded. The blue outline stays visible until you left-click anywhere. Clearing it leaves the cut in place. Press **U** to undo the cut. With no selection, Space starts or finishes a range as usual.

**Paused jogging** plays a short audio snippet from each frame, reversed when you jog backward. **Jogging during playback** seeks and continues playing forward. If you land in a section omitted from the preview, playback advances to the next retained section.

Hold **Ctrl** to zoom without moving the playhead. One mousewheel tick, ten left-wheel ticks, or a hundred right-wheel ticks double the magnification. At maximum zoom, the timeline shows half a second or the entire clip if shorter. The view follows the playhead near either edge.

Resize the window to spread the timeline and waveform across its full width. The visible time range stays the same. VEdit scales the cached preview to fit above the controls, keeping the whole picture visible at its original aspect ratio.

## Choose what to export

By default, VEdit removes marked sections. Use `--keep` to assemble just the marked sections in source order. The header shows **REMOVE** or **KEEP**. The waveform and timeline always show the source, so you can revisit any edit.

```sh
vedit recording.mp4 -o final.mp4
vedit recording.mp4 --keep -o highlights.mp4
```

The input path goes first. The command opens the editor. Press **E** to start encoding after completing at least one range and closing any pending mark.

| File | Purpose |
|---|---|
| `recording.mp4` | Original video |
| `recording.mp4.vedit.json` | Editable session written by **S** |
| `recording.edited.mp4` | Default video output written by **E** |

Existing videos are never overwritten. Automatic names advance to `recording.edited-2.mp4`, `recording.edited-3.mp4`, and so on. An explicit `-o` path must be unused.

Export reads the original video at source resolution and encodes H.264 with libx264 at CRF 18. It uses the first video stream and, when present, the first audio stream encoded as AAC. Other tracks and subtitles are omitted.

## Resume an edit

Saving is manual. **S** updates the JSON file beside the source. It records frame ranges, the playhead, any unfinished mark, the keep/remove mode, and the source size in bytes.

Run `vedit recording.mp4` again. Editing resumes when the preview cache reaches the frames needed by the saved session. A saved keep mode carries over on reopening. Passing `--keep` overrides a saved remove mode.

To start a separate edit, move the JSON file aside before reopening the video. If VEdit reports a changed source size or invalid session, check that the JSON belongs to this recording.

## Tune the wheels

```sh
vedit recording.mp4 --left-step 10 --right-step 1 --mouse-step 100
vedit recording.mp4 --invert
```

The first command shows the defaults. Each step accepts a positive whole number of frames per tick and scales that wheel's zoom speed too. Keyboard steps stay fixed. `--invert` reverses both MIDI wheels.

VEdit connects to the first MIDI input whose name contains `Hercules`, `DJControl`, or `Starlight`. If the header shows **KEYS**, check the connection and relaunch. The mapping uses relative CC 10 on zero-based channels 1 and 2, with notes 6, 7, and 5 for Cue, Play, and Sync.

## Preview storage and sound

FFmpeg builds a temporary cache of independently readable JPEG frames up to 854 × 480 and stereo 48 kHz PCM audio. This lets VEdit jump directly to a frame without decoding from an earlier keyframe on each wheel tick. The gray bar shows the available footage. The blue waveform shows peaks from both audio channels.

Allow several gigabytes of free space per hour, depending on frame rate and image detail. To put the cache on a fast disk, set `VEDIT_CACHE_DIR` when launching.

```sh
VEDIT_CACHE_DIR=/path/to/fast/disk vedit recording.mp4
```

By default VEdit uses `XDG_CACHE_HOME` or `~/.cache`. It removes the temporary preview files on normal exit. Saved sessions remain beside the original video.

On Linux, look for **VEdit / Preview** in the Playback tab of `pavucontrol`. The stream opens on the system default output and can move between speakers while VEdit runs. If the audio server stalls, you can still edit, save, and quit.

## Development

The automated tests generate their own media. They cover MIDI input, cut boundaries, audio splices, session recovery, variable frame rates, and large exports.

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --release --locked
```

To measure cached frame reads and RGB decoding on your own clip, run the optional benchmark. It excludes controller, display, and speaker latency.

```sh
VEDIT_BENCH=recording.mp4 cargo test --release --bin vedit random_access -- --ignored --nocapture
```

To inspect messages from a connected MIDI controller, run `cargo test --test midi_explore -- --ignored --nocapture`.
