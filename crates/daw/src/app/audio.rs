//! Audio clips: takes recorded from the microphone and imported WAV files.
//! Each file becomes an audio channel, and its clips play parts of the file.

use std::path::{Path, PathBuf};

use daw_engine::input::Take;
use daw_engine::song::PlayMode;
use daw_model::tempo::TempoMap;
use daw_model::time::Ticks;
use daw_model::{ChannelId, Source};

use super::App;

/// Files that import as audio.
pub const EXTENSIONS: &[&str] = &["wav", "wave"];

impl App {
    /// Arm or disarm the microphone. While armed, every stretch of song
    /// playback records a take.
    pub fn toggle_audio_recording(&mut self) {
        if self.session.recording_armed() {
            let takes = self.session.disarm_recording();
            self.set_status("audio recording off");
            self.place_takes(takes);
            return;
        }
        if let Err(error) = self.session.arm_recording() {
            self.set_status(format!("could not open the microphone: {error}"));
            return;
        }
        // Takes are placed by song position, so pattern playback cannot record.
        if self.mode != PlayMode::Song {
            self.mode = PlayMode::Song;
            self.refresh();
            self.return_to_start();
        }
        self.set_status("audio recording armed: play to record");
    }

    /// Disarm and place the takes so far, before the project, the play mode,
    /// or the engine's clock changes underneath the recorder.
    pub fn stop_audio_recording(&mut self) {
        if self.session.recording_armed() {
            self.toggle_audio_recording();
        }
    }

    /// Place the takes that ended since the last tick.
    pub(super) fn collect_takes(&mut self) {
        let (takes, overflowed) = self.session.collect_takes();
        if overflowed {
            self.set_status("audio input fell behind; part of the take is missing");
        }
        self.place_takes(takes);
    }

    fn place_takes(&mut self, takes: Vec<Take>) {
        for take in takes {
            match self.place_take(take) {
                Ok(Some(path)) => self.set_status(format!("recorded {}", path.display())),
                Ok(None) => {}
                Err(error) => self.set_status(format!("could not save the take: {error}")),
            }
        }
    }

    /// Write a take to the recordings folder and place it on the first free
    /// track. Returns the file, or `None` when the take is empty.
    pub(super) fn place_take(&mut self, take: Take) -> Result<Option<PathBuf>, String> {
        let channels = usize::from(take.channels.max(1));
        let frames = take.samples.len() / channels;
        if frames == 0 {
            return Ok(None);
        }
        let path = write_take(&recordings_dir(self.path.as_deref()), &take.samples[..frames * channels], take.channels, take.sample_rate)?;
        let start = take.start.max(0.0).round() as Ticks;
        let length = audio_ticks(&self.project.tempo_map(), start as f64, frames as f64 / f64::from(take.sample_rate));
        self.checkpoint();
        self.add_audio(&path, start, length, None);
        self.edited();
        Ok(Some(path))
    }

    /// Render only the selected pattern/audio clips through their mixer
    /// paths. Master processing remains live on the consolidated audio.
    pub fn consolidate_selection(&mut self) -> Result<(), String> {
        if self.rendering.busy() { return Err("an audio render is already running".into()); }
        let selected = self.playlist.selected.clone();
        let clips: Vec<_> = self.project.playlist.clips.iter()
            .filter(|c| selected.contains(&c.id) && !c.muted && !matches!(c.source, daw_model::ClipSource::Automation(_))).cloned().collect();
        let start = clips.iter().map(|c| c.start).min().ok_or("select pattern or audio clips first")?;
        let end = clips.iter().map(|c| c.end()).max().ok_or("selection has no end")?;
        self.poll_midi();
        self.finish_midi();
        self.stop_audio_recording();
        self.session.store_states(&mut self.project);
        let mut render = self.project.clone();
        render.playlist.loop_range = None;
        let master_automation: Vec<_> = render.automation.iter().filter(|a| matches!(a.target,
            daw_model::Target::InsertVolume(daw_model::MASTER) | daw_model::Target::InsertPan(daw_model::MASTER)))
            .map(|a| a.id).collect();
        render.playlist.clips.retain(|c| match c.source {
            daw_model::ClipSource::Automation(id) => !master_automation.contains(&id),
            _ => selected.contains(&c.id),
        });
        let master = render.mixer.insert_mut(daw_model::MASTER).ok_or("missing master insert")?;
        master.effects.clear();
        master.volume = 1.0;
        master.pan = 0.0;
        master.mute = false;
        let folder = recordings_dir(self.path.as_deref());
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let path = folder.join(format!("consolidated-{}.wav", crate::project_files::stamp()));
        let options = crate::render::RenderOptions { depth: daw_engine::output::BitDepth::Float32, range: Some((start, end)), tail_seconds: self.project.render.consolidation_tail_seconds };
        let renderer = self.session.renderer(&render)?;
        let tail = render.tempo_map().ticks_spanned(end as f64, options.tail_seconds).round() as Ticks;
        self.rendering.start(renderer, super::rendering::Kind::Consolidate { clips, start, length: end - start + tail }, path, options, self.revision)?;
        self.set_status("consolidating selection");
        Ok(())
    }

    pub(super) fn place_consolidation(&mut self, path: &Path, clips: &[daw_model::Clip], start: Ticks, length: Ticks) {
        self.checkpoint();
        for clip in &mut self.project.playlist.clips {
            if clips.iter().any(|c| c.id == clip.id) { clip.muted = true; }
        }
        let channel = self.add_audio(path, start, length, None);
        let audio = self.project.channel_mut(channel).expect("new channel");
        audio.volume = 1.0;
        audio.pan = 0.0;
        audio.insert = daw_model::MASTER;
        self.playlist.selected = self.project.playlist.clips.iter().filter(|c| c.source == daw_model::ClipSource::Audio(channel)).map(|c| c.id).collect();
        self.session.stop();
        self.playing = false;
        self.edited();
        self.return_to_start();
        self.set_status(format!("consolidated {} clips", clips.len()));
    }

    /// Add a WAV file as an audio channel with one clip of the whole file at `start`.
    pub fn import_audio(&mut self, path: &Path, start: Ticks) -> Result<ChannelId, String> {
        let path = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let length = audio_ticks(&self.project.tempo_map(), start as f64, file_seconds(&path.to_string_lossy())?);
        self.checkpoint();
        let channel = self.add_audio(&path, start, length, None);
        self.edited();
        self.set_status(format!("imported {}", path.display()));
        Ok(channel)
    }

    /// Place dropped WAV files at `start`, each on its own track from `track`
    /// down, as one undo step.
    pub fn drop_audio(&mut self, paths: &[PathBuf], start: Ticks, track: usize) {
        let tempo = self.project.tempo_map();
        let mut files = Vec::new();
        for path in paths {
            let read = std::fs::canonicalize(path).map_err(|e| format!("could not read {}: {e}", path.display()))
                .and_then(|path| Ok((audio_ticks(&tempo, start as f64, file_seconds(&path.to_string_lossy())?), path)));
            match read {
                Ok(file) => files.push(file),
                Err(error) => self.set_status(error),
            }
        }
        if files.is_empty() { return; }
        self.checkpoint();
        crate::panels::playlist::grow_tracks(self, track + files.len());
        let names: Vec<_> = files.iter().map(|(_, p)| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        for (index, (length, path)) in files.into_iter().enumerate() {
            self.add_audio(&path, start, length, Some(track + index));
        }
        self.edited();
        // A file that could not be read keeps its error in view.
        if names.len() == paths.len() { self.set_status(format!("imported {}", names.join(", "))); }
    }

    /// Length of an audio channel's whole file in seconds.
    pub fn audio_seconds(&self, channel: ChannelId) -> Option<f64> {
        let Source::Audio { path } = &self.project.channel(channel)?.source else { return None };
        if let Some((sample, _)) = self.session.waveform(path) {
            return Some(sample.left.len() as f64 / sample.sample_rate);
        }
        file_seconds(path).ok()
    }

    /// `track` is where the clip goes; `None` takes the first free one.
    fn add_audio(&mut self, path: &Path, start: Ticks, length: Ticks, track: Option<usize>) -> ChannelId {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let channel = self.project.add_channel(&name, Source::Audio { path: path.to_string_lossy().into_owned() });
        let track = track.unwrap_or_else(|| self.project.free_track(start, start + length.max(1)));
        self.project.add_audio_clip(track, start, channel, length);
        crate::panels::channel_rack::select(self, channel);
        self.playlist.brush = Some(daw_model::ClipSource::Audio(channel));
        channel
    }
}

/// Length of a WAV file in seconds, read from its header.
pub fn file_seconds(path: &str) -> Result<f64, String> {
    let reader = hound::WavReader::open(path).map_err(|e| format!("could not read {path}: {e}"))?;
    Ok(f64::from(reader.duration()) / f64::from(reader.spec().sample_rate))
}

/// Whole ticks, at least one, that `seconds` of audio span when played
/// from tick `start` under `tempo`.
pub fn audio_ticks(tempo: &TempoMap, start: f64, seconds: f64) -> Ticks {
    (tempo.ticks_spanned(start, seconds).round() as Ticks).max(1)
}

/// `recordings` next to the project file, or in the app's data folder for
/// a project that has not been saved.
pub(super) fn recordings_dir(project: Option<&Path>) -> PathBuf {
    match project.and_then(Path::parent) {
        Some(folder) => folder.join("recordings"),
        None => dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("daw").join("recordings"),
    }
}

/// Write interleaved samples to the first free `take N.wav` in `dir`.
fn write_take(dir: &Path, samples: &[f32], channels: u16, sample_rate: u32) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let path = (1..).map(|n| dir.join(format!("take {n}.wav"))).find(|p| !p.exists()).expect("a free name");
    let spec = hound::WavSpec { channels, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let write = || -> Result<(), hound::Error> {
        let mut writer = hound::WavWriter::create(&path, spec)?;
        for &sample in samples {
            writer.write_sample(sample)?;
        }
        writer.finalize()
    };
    write().map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}
