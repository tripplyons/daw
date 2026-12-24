# DAW

A digital audio workstation (DAW) written in Rust with [Rune](https://github.com/anomalyco/rune). It hosts VST3 and Audio Unit plugins, arranges its panels as tiles the way an i3 or sway window manager does, and has FL Studio style patterns, a playlist, a mixer, and an automation editor.

It runs on macOS and Linux. Audio Units are macOS only. On Linux, plugin editor windows use X11, or XWayland on Wayland desktops.

## Requirements

- Rust 1.88 or newer (edition 2024), installed with [rustup](https://rustup.rs)
- macOS: Xcode Command Line Tools (`xcode-select --install`)
- Linux: the ALSA, X11, xkbcommon, and Wayland development packages. On Debian or Ubuntu:

```sh
sudo apt-get install build-essential pkg-config libclang-dev libasound2-dev libx11-dev libxkbcommon-dev libwayland-dev
```

On Linux, audio goes through ALSA, which PipeWire and PulseAudio also accept. File dialogs use the XDG desktop portal, or `zenity` when no portal is running. Without an output device the app still edits projects and exports WAV files.

## Run

```sh
git clone https://github.com/tripplyons/daw.git
cd daw
cargo run --release
```

The first build takes a few minutes. Debug builds also work (`cargo run`); the workspace compiles dependencies with optimizations so audio keeps up in either mode.

Tempo edits apply when you press Enter or leave the BPM field. You can also drag the "BPM" label up or down. Drag the clock sideways to move through the song, or double-click it to go to the start.

The line along the bottom of the window says what the mouse does where it is, and shows the value of the slider you are moving. Turn it off with "mouse hints" in settings. While the song plays, the playlist, piano roll, and automation editor scroll to keep the playhead in view; "follow playhead" in settings turns that off.

The transport separates playback, pattern selection, recording, and file actions. "Stop" returns to the start marker; "rewind" stops and moves the marker to the loop start or song start. The "file" menu contains new, open, save, import, and export actions.

Panel headers keep common actions visible. "More", or a right-click on the header, opens the full toolset with the tile's focus, split, and close actions. Double-click a header to fill the window with that tile; "restore" brings the other tiles back. Drag a header onto another tile to swap the two, and double-click a divider to make both sides equal. In a window narrower than 1000 points, one tile shows at a time and a row of tabs switches between them. Hover a control for its purpose and shortcuts. Settings has a saved UI scale from 75% to 200%.

Messages such as "saved" or "undo: changed pattern chords" appear for a few seconds in the bottom-right corner. Errors stay until you close them. When the browser adds a plugin to a panel that is not on screen, the message has a "show" button that opens that panel. Above the plugin list, the browser names the mixer insert that receives new effects.

On macOS, the menu bar has File, Edit, View, Transport, and Window menus that list every command with its shortcut.

Use the dropdown in the playlist header to choose a pattern, automation clip, or audio clip. Hover an empty track to preview placement and click to place it. Click the body of an existing clip to use its source, or double-click to open it. Selecting a pattern also updates the transport and piano roll.

Use the instrument dropdown in the piano roll header to switch between existing instruments. Add synths or load samples in the channel rack. The menu shows how many notes each instrument has in this pattern. Click to place a note at the displayed **Length**, or drag right to draw a different length and reuse it for the next note. **Snap** controls spacing independently of note length. Hold Alt to bypass snapping.

In the piano roll, hover the keyboard to see each key's name. Press a key to hear it for as long as you hold the button, and to select every note at that pitch. Drag along the keys to hear each one in turn and select the notes in that range. A note you place or grab also sounds until you let go. Hold Cmd or Shift to add to the selection. Notes from the pattern's other channels show as dim ghost notes. Hover one to see its channel, and click it to edit that channel. Shift-click it to layer a note on the current instrument instead. The "Ghost notes" button hides them. When the roll is at least 220 points tall, a velocity lane runs along its bottom. Drag across the lane to set the velocity of the notes at each point. One undo reverts the whole drag.

## Build with Bazel

The repo also builds with [Bazel](https://bazel.build) through [rules_rust](https://github.com/bazelbuild/rules_rust). `.bazelversion` pins Bazel 9.3.3; install it with [Bazelisk](https://github.com/bazelbuild/bazelisk) or Homebrew (`brew install bazel`).

```sh
bazel run -c opt //crates/daw
bazel build //...
bazel test //...
```

`-c opt` builds with optimizations, like `cargo run --release`. The first build compiles every dependency and takes a few minutes.

Pass arguments after `--`, for example `bazel run -c opt //crates/daw -- song.dawproj`. Relative paths resolve from the directory where you ran `bazel`.

Third-party crates come from `Cargo.lock` and the `Cargo.toml` files, so add dependencies with Cargo as usual. Dependencies between the workspace crates are listed in each crate's `BUILD.bazel`; update those when one crate starts using another.

## Build a .app (macOS)

```sh
scripts/bundle-app.sh
open target/release/DAW.app
```

The script builds a release binary with Bazel and wraps it in `target/release/DAW.app` with an ad-hoc code signature, which is enough to run it on your own Mac. Pass `--install` to also copy it to `/Applications`; it refuses to replace a different app already at that path.

The bundle declares the `.dawproj` file type, so double-clicking a project in Finder (or dropping one on the Dock icon) opens it in DAW. After `--install`, only the copy in `/Applications` handles these files. It also carries the microphone usage text that macOS shows before audio recording.

## Plugins

On startup the app scans the standard plugin folders:

- macOS: `/Library/Audio/Plug-Ins/VST3`, `~/Library/Audio/Plug-Ins/VST3`, and every Audio Unit registered with macOS
- Linux: `/usr/lib/vst3`, `/usr/local/lib/vst3`, and `~/.vst3`

A Linux VST3 bundle needs a binary for your CPU, such as `Contents/x86_64-linux/` or `Contents/aarch64-linux/`. A project with Audio Units still opens on Linux; those plugins show a load error.

Each plugin is scanned in a separate process, so a plugin that crashes or hangs during the scan is listed as failed instead of closing the app. Results are cached in `~/Library/Application Support/daw/plugins.ron` on macOS and `~/.local/share/daw/plugins.ron` on Linux; later scans only probe new or updated plugins. The browser panel's "rescan" button and `daw plugins --scan` also retry failed plugins, while keeping successful results for unchanged plugins cached. Startup retains cached failures so broken plugins are not probed on every launch.

Click a plugin in the browser panel to use it: an instrument gets a new channel in the channel rack, and an effect goes on the selected mixer insert. Drag a plugin to choose the place instead. Drop an instrument on the channel rack for a new channel, or on a mixer insert for a new channel routed to that insert. Drop an effect on a channel to put it on that channel's insert, or on a mixer insert or its effect list.

## Audio clips

Audio clips play part of a WAV file at its own speed, without following tempo changes. Each file gets an audio channel in the channel rack, which sets its volume, pan, and mixer insert; double-click an audio clip to select its channel.

- Import: press Cmd+I, click "+ audio" in the playlist toolbar, or drop WAV files on the window. The clip starts at the song start marker on the first free track. Files dropped on the playlist land at the pointer instead, one track each, and files dropped on the channel rack become sampler channels.
- Record: press Cmd+Shift+A or click "audio" in the recording row to arm the default input device, then play in song mode. Each stretch of playback becomes a take, written to the recordings folder and placed on the first free track. Saving the project embeds the take in the project file. Input latency is compensated. Click "audio" again to disarm. The app asks for microphone access the first time.
- Edit: drag a clip's left or right edge to trim it, Alt-click to split it, Shift-drag to copy it, and Cmd+C, Cmd+V, and Cmd+D to copy, paste, and duplicate it. After an import or a take, the selected clip source is that file, so a click places the whole file again.

A take recorded over a loop keeps going past the loop end as one clip.

Plugin parameter drags create one undo step in both the parameter panel and native plugin windows. Undo and redo restore plugin state and pending parameter values, including automation recorded during the drag.

Select audio clips to show their pitch, duration, and reverse controls below the playlist. Pitch shifts keep the duration; duration changes keep the pitch. Type semitones and cents, or an exact duration ratio, then press Enter or click "set". Reset buttons restore pitch, cents, or the duration ratio. The pitch slider moves in cents. Turn on "stretch" in the playlist toolbar to stretch an audio clip by dragging its edge. Pitch and stretch drags show a preview and queue background processing on release. The progress bar has a cancel button. Cancelling keeps the edit in the project; click "retry audio processing" to finish it. Undo restores a cached version immediately when available. With stretch off, edge drags trim the file. These edits stay in the project and leave the source WAV unchanged. Recent processed versions are reused by undo and redo. Inactive cached audio is limited to 256 MiB and 64 entries; the current project's audio stays available.

Select pattern or audio clips and click "consolidate", or press Cmd+Shift+C in the playlist, to render the selection to a stereo WAV on a free track. The render runs in the background with progress and cancellation. The originals are muted after it finishes and retained for undo. Editing the project during consolidation discards the result so it cannot replace a changed selection. Insert effects and routing are rendered into the file; master effects and master gain remain live. Settings has separate export and consolidation tails from 0 to 120 seconds. These values are saved in the project. A consolidated clip includes its chosen tail. Ranged renders stop new notes and clips at the range end, then render the effect tail.

## Patterns and unique clips

Right-click the pattern picker and choose "clone pattern" to copy its notes into a new pattern. Select playlist clips and click "unique", or press Cmd+U in the playlist, to give each clip an independent source. Other instances keep their original pattern or automation envelope. Audio clips get independent channel settings and continue sharing the same WAV file. Placement and trims stay intact.

## Moving channels, inserts, and effects

Drag a channel by its name to reorder the rack, or drop it on a mixer insert to send it there. Drag a mixer strip by its name to reorder the inserts. Drag an effect by its grip to reorder the chain, or drop it on another strip to move it there. The place it would go lights up. Each drop is one undo step, and Escape cancels the drag.

## Mixer sends and sidechains

Select a mixer insert. Its effects panel has an output route, a "send to" picker for parallel audio, and a "sidechain to" picker for detector audio. Each send has a level slider and a remove button. Gain, pan, and send level changes update playback as you drag. Sends use the source insert's signal after its effects, fader, and pan. Routes that would create feedback are refused.

A sidechain feeds the first auxiliary audio input of each effect on the destination insert. The detector signal is separate from the destination's audible input. To set one up from the effect's side, select the insert with the effect, such as a compressor on the bass, and pick the source in "sidechain from". You can also select the source and pick the destination in "sidechain to", which lists only inserts with an effect that can take a sidechain.

Effects that have a sidechain input show "(sc)" after their name. After you add a sidechain, a notice names the plugin it drives and offers to open its editor, because many plugins ignore the input until their external sidechain switch is on. If no effect on the destination has a sidechain input, the panel says so in red.

Mixer strips show "sc < Kick" on an insert that a sidechain drives. The source keeps its normal output route. Turn on "detector only" on the source to silence its output and audio sends, so it is heard only through its sidechains, as with a ghost kick that only drives ducking. Its strip then shows "sc > Bass" instead of its output.

From the command line, `daw edit FILE send add FROM TO --sidechain` adds a sidechain and `daw edit FILE insert set FROM --detector-only true` makes the source detector only.

## Live MIDI

Open settings (Cmd+comma), choose a MIDI input, and select an instrument channel. "Rescan inputs" updates the device list. The choice is saved in the config. MIDI note input plays the selected instrument even while stopped; a note-off returns to the instrument that received its note-on.

Click "MIDI" in the recording row or press Cmd+Shift+R to arm recording, then play. Pattern mode records into the current pattern. Song mode creates a "MIDI take" pattern and playlist clip at the start marker or loop start, growing the take as needed. Pitch, velocity, start, and duration are recorded. Notes crossing a loop boundary are split; holding a key across several passes fills one loop. Stop or disarm to finish held notes.

### Computer keyboard input

Click "keyboard C4" in the transport or press Cmd+Shift+M (Ctrl+Shift+M on Windows/Linux) to enable computer-keyboard notes. Select an instrument, then use **A W S E D F T G Y H U J K** for a chromatic octave, starting at middle C (MIDI 60). Hold several keys to play chords. Z/X lower or raise the octave; the transport shows the current starting octave. The toggle shortcut is configurable in settings. On macOS, notes and octave keys also work while a plugin editor is focused. While enabled, these keys take priority over plugin controls, except in editable native text fields. Custom plugin text controls may require turning keyboard mode off to type. Leaving or closing the editor releases held notes.

This mode starts off and uses physical QWERTY key positions in the main window. Mapped bare-letter keys play notes instead of panel commands while enabled. Text entry and modified shortcuts still work. Notes retain their original instrument and pitch until release, even if you change the selected channel or octave. Disabling the mode or leaving the window releases held computer notes. Use the existing MIDI recording controls to record them, just as with a MIDI device.

## Renaming

Right-click a channel name, a mixer strip, or a playlist track name to open a menu with rename and delete; channels also have preview. Double-clicking a mixer strip's name or a playlist track name goes straight to renaming. Right-click the pattern picker in the top bar or the clip picker in the automation editor to rename a pattern or automation clip. Enter or clicking away saves the name, Escape cancels, and Cmd+Z undoes it. Right-click a playlist clip for open, duplicate, make unique, consolidate, mute, and delete actions. Right-clicking a selected clip keeps the selection so these actions can edit several clips. Shift+F10 opens the selected item's menu. Use Up/Down and Enter to choose menu entries, or Escape to dismiss.

## Files

- Projects are saved as `.dawproj` files. Closing, starting a new project, or opening another one asks to save unsaved changes first.
- Every save embeds the project data, plugin states, and all referenced audio and sampler WAVs in one `.dawproj` file. Imported audio, recorded takes, and consolidated audio travel with that file. Saves replace the project atomically; a missing audio file fails the save and leaves the previous file intact.
- WAV exports run in the background with progress and cancellation, using a snapshot and separate plugin instances so playback can continue. Cancelled or failed exports leave existing destination files untouched.
- Saves, autosaves, and packaging write on a background worker. Closing waits for a requested save to finish. Edits made during a save remain unsaved after it finishes.
- Autosave defaults to every two minutes when the project has changed, including plugin parameter edits and changes during playback. Each snapshot embeds the referenced WAVs and captures current plugin settings. Settings can change the interval or turn it off. Ten snapshots per project are kept under `~/Library/Application Support/daw/backups` on macOS or `~/.local/share/daw/backups` on Linux. "Recover backup" opens a snapshot as an unsaved project, so Save As keeps the recovery without overwriting the backup.
- Project files are ZIP archives with a text project document and an `assets` folder. Opening extracts working copies to the app's cache for playback; the saved file contains the originals. Older text-only `.dawproj` files still open and become self-contained on the next save.
- "Package project" in settings writes the same contents with a `.dawzip` extension. Both extensions open in the app and work with the CLI. Plugins must still be installed; files managed internally by a third-party plugin are not included.
- Key bindings are saved to `~/.config/daw/config.json`, or to `$XDG_CONFIG_HOME/daw/config.json` when that variable is an absolute path. Edit them on the settings page (Cmd+comma).

## Command line

With no command, `daw [project]` opens the app. Subcommands read and change project files without a window:

```sh
daw new song.dawproj
daw show song.dawproj                      # overview with ids
daw edit song.dawproj note add 10 9 E4 1beat 2step
daw edit song.dawproj clip add pattern:10 0 4bar
daw batch song.dawproj edits.txt            # many edits with one load and save
daw plugins                                # installed plugins from the scan cache
daw params song.dawproj 42 Cutoff=0.3      # set plugin parameters
daw export song.dawproj song.wav --range 16bar..24bar --tail 4.5 --stems stems
daw analyze song.wav stems/*.wav           # levels and octave bands
daw pack song.dawproj song.dawzip          # project and referenced audio
daw unpack song.dawzip relocated-song      # destination must be a new folder
```

`daw --help` lists every command.

### Agent skill

The `daw-project` skill in `.claude/skills/daw-project` teaches coding agents to use these commands: the project model, value formats, and a worked example. Claude Code loads it automatically inside this repository. To use it in other folders, put `daw` on your PATH and install the skill for your user. From the repository root:

```sh
cargo install --path crates/daw
mkdir -p ~/.claude/skills
ln -s "$PWD/.claude/skills/daw-project" ~/.claude/skills/daw-project
```

The symlink keeps the skill in step with the repository; copy the folder instead if you want a fixed version. Other agents that read `SKILL.md` folders can use the same folder, for example by linking it into `~/.agents/skills`.

## Default keys

Cmd is the primary shortcut modifier on macOS. On Windows and Linux, Ctrl replaces Cmd everywhere in this README. Keys match by physical position, so they work on any keyboard layout. Saved custom bindings are unchanged. Resize tiles by dragging a divider or using the resize actions in the command palette. On macOS, use the app menu to hide DAW while Cmd+H is bound to focus left.

| Keys | Action |
| --- | --- |
| Cmd+Shift+P | Command palette: search every action and panel, use the arrow keys to pick one, then press Enter |
| Cmd+arrows or Cmd+H/J/K/L | Focus the tile to the left, below, above, or right |
| Cmd+Shift+arrows or Cmd+Shift+H/J/K/L | Move the focused tile |
| Cmd+Enter | Split the focused tile |
| Cmd+Shift+B / Cmd+B | Next split stacked / side by side |
| Cmd+P | Change the focused tile's panel |
| Cmd+T | Open the focused panel's tools |
| Cmd+F | Focus mode (one tile fills the window) |
| Cmd+W | Close the focused tile |
| Cmd+1 to Cmd+9 | Switch workspace |
| Space | Play or stop |
| Escape | Cancel the current drag; otherwise stop and rewind |
| Tab | Switch between pattern and song mode |
| Cmd+Shift+G | Bind mode: the next control you touch gets an automation clip |
| Cmd+R | Record automation |
| Cmd+Shift+A | Arm audio recording from the microphone |
| Cmd+Shift+R | Arm MIDI note recording |
| Cmd+Shift+M | Toggle computer-keyboard notes |
| Cmd+U in playlist | Make selected clips unique |
| Cmd+Shift+C in playlist | Consolidate selection to audio |
| Arrows in playlist, piano roll, or automation | Move the selection |
| Up/down in channel rack, left/right in mixer | Select the next channel or insert |
| M in playlist | Mute or unmute selected clips |
| Delete | Delete the selection in the focused panel |
| Shift+F10 | Open the selected item's menu |
| Cmd+Z / Cmd+Shift+Z | Undo / redo; the message names what changed |
| Cmd+N / Cmd+O / Cmd+S / Cmd+Shift+S | New / open / save / save as |
| Cmd+E | Export WAV |
| Cmd+I | Import a WAV file as an audio clip |
| Cmd+comma | Settings |

On macOS, bound keys also work while a plugin window is in front, as long as the plugin does not use the key itself.

## Mouse

The piano roll, playlist, and automation editor follow FL Studio's mouse scheme, with Cmd in place of Ctrl on macOS. Right-click, and Ctrl+click on macOS, open a menu or delete but never drag.

| Mouse | Action |
| --- | --- |
| Click empty space | Draw a note, place the chosen clip, or add a point |
| Drag a note, clip, or point | Move the selection |
| Drag a note or clip edge | Resize from that end; the other end stays in place |
| Cmd+drag | Select a box; add Shift to keep the current selection |
| Cmd+click | Add the item to the selection or remove it |
| Shift+drag a note or clip | Copy the selection; the originals stay |
| Alt while placing or dragging | Ignore the snap grid |
| Right-click | Delete a note or point, or open a clip's menu |
| Alt+click a clip | Split it at the pointer |
| Double-click a clip | Open its pattern, automation, or audio channel |
| Drag a playlist track name | Reorder the track and its clips at the highlighted line |
| Click the playlist ruler | Move the start marker |
| Drag the playlist ruler | Set the loop range; right-click the ruler to clear it |
| Drag the bar under the loop range, or its ends | Move or resize the loop |
| Drag down the playlist's mute buttons | Mute or unmute several tracks |
| Drag to the edge of the panel | Scroll while dragging |
| Middle-button drag | Pan |
| Escape while dragging | Put everything back |

A selection dragged against the start of the song or the first track stops as a group, so its spacing stays the same.

In the automation editor, click the ruler to move the song there. Shift+click also toggles a point, Alt+drag on a segment bends it, and Shift locks a drag to one axis.

In the channel rack, click a channel name to select the channel, and double-click it to open its plugin window or synth controls. Drag across steps to turn them on or off. In the mixer, click S to solo only that insert, and click it again to turn solo off. Cmd+click S adds the insert to the soloed inserts or removes it.

Sliders and faders move from where you grab them, without jumping to the pointer. Hold Shift for fine steps, hold Alt and scroll to nudge, double-click to reset, and right-click to automate.

In an open dropdown, use the arrow keys, Home, and End, or type the first letter of a choice. Enter picks it and Escape closes the list.

## Scrolling

The piano roll, playlist, and automation editor share one scheme. Zooming keeps the spot under the cursor in place.

| Scroll with | Action |
| --- | --- |
| nothing | Scroll up and down (keys, tracks, or values) |
| Shift, or a sideways trackpad swipe | Scroll sideways in time |
| Cmd | Zoom time |
| Alt | Zoom height: key height, track height, or the automation value range |
| Alt+Shift over a note | Change the note's velocity |

Pinch on a trackpad to zoom time. Each editor also has scroll bars, with buttons beside them to zoom in and out and to fit everything in view.

The mixer strips scroll sideways with a plain scroll wheel.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

On macOS, the native sidechain tests use the free kHs Compressor VST3 and Audio Unit plugins. With both installed:

```sh
cargo test -p daw-plugins --test khs_sidechain -- --ignored --test-threads=1
```

With Bazel, run them outside the sandbox, because the Audio Unit fails to load inside it:

```sh
bazel test //crates/daw-plugins:khs_sidechain_test --test_arg=--ignored --test_arg=--test-threads=1 --strategy=TestRunner=local
```

The workspace has four crates:

- `daw-model`: the project data (patterns, playlist, mixer, automation, layout)
- `daw-engine`: real-time audio rendering and the built-in synth
- `daw-plugins`: VST3 and Audio Unit scanning, loading, and editor windows
- `daw`: the Rune app

## License

MIT. See [LICENSE](LICENSE).
