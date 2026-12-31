use anyhow::{Context, Result, anyhow, bail, ensure};
use rusty_captions_engine::{
    Recognizer, Updates,
    capture::{self, Meter, Source, Tuning},
    engines, files,
    history::{self, Format},
    session::{MAX_PHRASES, Request, Session, Update},
    speech::{self, Phrase, Whisper},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
    sync::{atomic::Ordering, mpsc::TryRecvError},
    time::SystemTime,
};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

fn local_path(path: &Path) -> Result<()> {
    ensure!(
        crate::store::local(path) && !path.components().any(|part| part == Component::ParentDir),
        "Choose a full path on a local drive."
    );
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Choose a file.")?;
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let port = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    ensure!(
        !name.ends_with(['.', ' '])
            && !name.contains(['<', '>', '"', '|', '?', '*'])
            && !matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            && !port.is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s)),
        "Choose a valid name that is not reserved by Windows."
    );
    Ok(())
}

struct SpeechFile {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

impl SpeechFile {
    fn inspect(path: &Path) -> Result<Self> {
        local_path(path)?;
        files::local_file(path)?;
        let metadata = path.symlink_metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() > 0,
            "Choose a non-empty regular file, not a link."
        );
        Ok(Self {
            path: path.to_owned(),
            bytes: metadata.len(),
            modified: metadata.modified()?,
        })
    }

    fn hold(&self, path: &Path) -> Result<File> {
        ensure!(
            path == self.path,
            "Review this program and model before starting."
        );
        files::local_file(path)?;
        // Every block invokes the CLI again. Keep the reviewed files read-only for the session.
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(path)
            .context("Close other writers and review the program and model again.")?;
        let metadata = file.metadata()?;
        ensure!(
            path.symlink_metadata()?.is_file()
                && metadata.len() == self.bytes
                && metadata.modified()? == self.modified,
            "A selected speech file changed. Choose it again before listening."
        );
        Ok(file)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    size: u32,
    phrases: usize,
    bold: bool,
    times: bool,
    theme: usize,
    pinned: bool,
    threshold: i32,
    pause: usize,
    block: usize,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            size: 32,
            phrases: 2,
            bold: true,
            times: false,
            theme: 0,
            pinned: true,
            threshold: -46,
            pause: 460,
            block: 5,
        }
    }
}

impl Preferences {
    fn validate(self) -> Result<Self> {
        ensure!(
            (18..=72).contains(&self.size) && (1..=6).contains(&self.phrases) && self.theme <= 3,
            "Choose a text size from 18 to 72, 1–6 phrases and an available theme."
        );
        ensure!(
            (-65..=-20).contains(&self.threshold)
                && (240..=1100).contains(&self.pause)
                && (2..=15).contains(&self.block),
            "Use a threshold of −65 to −20 dBFS, 240–1,100 ms pause and 2–15 second blocks."
        );
        Ok(self)
    }

    fn read(path: &Path) -> Result<Option<Vec<u8>>> {
        path.try_exists()?
            .then(|| files::read_limited(path, 8192))
            .transpose()
    }

    fn from_request(request: &Value) -> Result<Self> {
        serde_json::from_value::<Self>(request["preferences"].clone())?.validate()
    }
}

#[derive(Default)]
struct Timeline {
    rows: Vec<Phrase>,
    first: usize,
    saved: usize,
    elapsed: u64,
}

impl Timeline {
    fn offset(&self) -> u64 {
        self.rows
            .last()
            .map_or(0, |last| self.elapsed.max(last.end))
    }

    fn begin(&mut self, start: u64) {
        self.first = self.rows.len();
        self.elapsed = start;
    }

    fn append(&mut self, batch: Vec<Phrase>) {
        self.rows
            .extend(batch.into_iter().take(MAX_PHRASES - self.rows.len()));
    }

    fn matches(&self, request: &Value) -> Result<String> {
        let indices: Vec<usize> = serde_json::from_value(request["indices"].clone())?;
        ensure!(
            !indices.is_empty()
                && indices.len() <= self.rows.len()
                && indices.last().is_some_and(|&i| i < self.rows.len())
                && indices.windows(2).all(|pair| pair[0] < pair[1]),
            "Select captions from the current history."
        );
        Ok(history::render(
            indices.iter().map(|&i| &self.rows[i]),
            Format::Text,
            request["times"] == true,
        ))
    }

    fn export(&mut self, request: &Value) -> Result<Value> {
        ensure!(!self.rows.is_empty(), "No completed captions to export.");
        ensure!(
            request["count"] == self.rows.len(),
            "History changed. Review it before exporting."
        );
        let format = match request["format"].as_str() {
            Some("txt") => Format::Text,
            Some("srt") => Format::Srt,
            Some("vtt") => Format::Vtt,
            _ => bail!("Choose TXT, SRT or WebVTT."),
        };
        let path = files::destination(
            PathBuf::from(request["path"].as_str().context("Choose a destination.")?),
            format.ext(),
        )?;
        local_path(&path)?;
        let text = history::render(&self.rows, format, request["times"] == true);
        files::save_new(&path, text.as_bytes())?;
        self.saved = self.rows.len();
        Ok(json!({"count": self.saved, "path": path}))
    }
}

struct Live {
    session: Session,
    _speech_files: Option<[File; 2]>,
    updates: Updates,
    start: u64,
    closed: bool,
    skipped: usize,
    meter: Option<Meter>,
    interim: String,
}

impl Live {
    fn status(&self) -> &'static str {
        if self.session.cancelled() {
            "Cancelling"
        } else if self.closed {
            "Finishing"
        } else if self.session.stopping() {
            "Stopping input"
        } else if self.meter.is_none() {
            "Opening device"
        } else if self.meter.as_ref().is_some_and(|m| m.speech) {
            "Speech detected"
        } else {
            "Listening"
        }
    }

    fn progress(&self) -> Value {
        json!({
            "status": self.status(), "stopping": self.closed || self.session.stopping(),
            "cancelled": self.session.cancelled(), "closed": self.closed,
            "queued": self.session.queued.load(Ordering::Relaxed), "skipped": self.skipped,
            "gaps": self.meter.as_ref().map_or(0, |m| m.gaps),
            "level": self.meter.as_ref().map_or(0., |m| m.level), "interim": self.interim
        })
    }

    fn drain(&mut self, timeline: &mut Timeline) -> Option<Result<()>> {
        if self.updates.pending() {
            if let Some(meter) = self.session.meter.take() {
                timeline.elapsed = self.start + meter.elapsed;
                self.meter = Some(meter);
            }
            if let Some(text) = self.session.preview.take() {
                self.interim = text;
            }
        }
        loop {
            match self.session.updates.try_recv() {
                Ok(Update::Phrases(batch)) => {
                    self.skipped += usize::from(batch.is_empty());
                    timeline.append(batch);
                }
                Ok(Update::InputClosed) => self.closed = true,
                Ok(Update::Finished(result)) => return Some(result),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    return Some(Err(anyhow!("Speech processing was interrupted.")));
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Engine {
    profile: Option<File>,
    prefs: Option<Preferences>,
    saved_settings: Option<Vec<u8>>,
    repair_settings: bool,
    sources: Vec<Source>,
    recognizers: Vec<Recognizer>,
    program: Option<SpeechFile>,
    model: Option<SpeechFile>,
    live: Option<Live>,
    timeline: Timeline,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(live) = self.live.take() {
            live.session.cancel();
            // Wait for WASAPI shutdown and any pending CLI cleanup on pipe EOF.
            while let Ok(update) = live.session.updates.recv() {
                if matches!(update, Update::Finished(_)) {
                    break;
                }
            }
        }
    }
}

impl Engine {
    fn lock_profile(path: &Path) -> Result<File> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .context("Cannot open the Captions preview session lock.")?;
        file.try_lock()
            .context("Another Captions preview is open. Use its window or close it first.")?;
        Ok(file)
    }

    fn init(&mut self) -> Result<Value> {
        let mut warning = None;
        if self.prefs.is_none() {
            let dir = crate::data_dir()?;
            self.profile = Some(Self::lock_profile(&dir.join("session.lock"))?);
            warning = self.load_preferences(&dir.join("display.json"));
        }
        Ok(json!({
            "preferences": self.prefs, "defaults": Preferences::default(), "warning": warning,
            "repairSettings":self.repair_settings,
            "codes": speech::LANGUAGES.split_whitespace().collect::<Vec<_>>()
        }))
    }

    fn load_preferences(&mut self, path: &Path) -> Option<String> {
        self.prefs = Some(Preferences::default());
        self.repair_settings = false;
        self.saved_settings = match Preferences::read(path) {
            Ok(bytes) => bytes,
            Err(e) => return Some(format!("Using defaults. Settings could not be read: {e:#}")),
        };
        let bytes = self.saved_settings.as_deref()?;
        match serde_json::from_slice::<Preferences>(bytes)
            .map_err(anyhow::Error::from)
            .and_then(Preferences::validate)
        {
            Ok(settings) => {
                self.prefs = Some(settings);
                None
            }
            Err(e) => {
                self.repair_settings = true;
                Some(format!(
                    "Using defaults. Save display & detection to replace invalid settings after review. {e:#}"
                ))
            }
        }
    }

    fn save_preferences(&mut self, request: &Value) -> Result<Value> {
        ensure!(
            self.profile.is_some(),
            "Reopen the Captions preview before saving settings."
        );
        self.write_preferences(&crate::data_dir()?.join("display.json"), request)
    }

    fn write_preferences(&mut self, path: &Path, request: &Value) -> Result<Value> {
        ensure!(
            !self.repair_settings || request["repair"] == true,
            "Confirm replacing the invalid display and detection settings first."
        );
        let next = Preferences::from_request(request)?;
        ensure!(
            self.saved_settings == Preferences::read(path)?,
            "Settings changed in another window. Reopen Captions before saving."
        );
        let bytes = serde_json::to_vec(&next)?;
        crate::store::save(path, &bytes)?;
        self.saved_settings = Some(bytes);
        self.repair_settings = false;
        self.prefs = Some(next);
        Ok(json!(next))
    }

    fn refresh(&mut self, request: &Value) -> Result<Value> {
        ensure!(
            request["consent"] == true,
            "Confirm listing audio devices and speech languages."
        );
        ensure!(self.prefs.is_some(), "Reopen Captions to refresh sources.");
        let devices = request["devices"]
            .as_bool()
            .context("Choose whether to refresh audio devices.")?;
        let mut warnings = Vec::new();
        if devices {
            self.sources = capture::sources().unwrap_or_else(|e| {
                warnings.push(format!("Cannot list audio devices: {e:#}"));
                Vec::new()
            });
        }
        self.recognizers = engines().unwrap_or_else(|e| {
            warnings.push(format!("Cannot list Windows speech languages: {e:#}"));
            Vec::new()
        });
        let warning = (!warnings.is_empty()).then(|| warnings.join("\n"));
        Ok(json!({
            "devices": self.sources.iter().map(|d| json!({"id":d.id,"output":d.output,"label":d.label()})).collect::<Vec<_>>(),
            "languages": self.recognizers.iter().map(|e| &e.label).collect::<Vec<_>>(), "warning": warning
        }))
    }

    fn inspect_file(&mut self, request: &Value) -> Result<Value> {
        let path = Path::new(request["path"].as_str().context("Choose a file.")?);
        let slot = match request["kind"].as_str() {
            Some("program") => {
                ensure!(
                    path.file_name()
                        .is_some_and(|name| name.eq_ignore_ascii_case("whisper-cli.exe")),
                    "Choose a trusted whisper-cli.exe, not a script or shortcut."
                );
                &mut self.program
            }
            Some("model") => {
                ensure!(
                    files::extension(path) == "bin",
                    "Choose a local whisper.cpp .bin model."
                );
                &mut self.model
            }
            _ => bail!("Choose a speech program or model."),
        };
        let file = SpeechFile::inspect(path)?;
        let result = json!({"path":path, "bytes":file.bytes});
        *slot = Some(file);
        Ok(result)
    }

    fn recognizer(&self, request: &Value) -> Result<speech::Engine> {
        match request["engine"].as_str() {
            Some("windows") => {
                let index: usize = serde_json::from_value(request["language"].clone())?;
                let engine = self
                    .recognizers
                    .get(index)
                    .filter(|engine| request["label"] == engine.label)
                    .context("Choose an installed Windows speech recognizer.")?;
                Ok(speech::Engine::Windows(engine.clone()))
            }
            Some("whisper") => {
                ensure!(
                    request["programConsent"] == true,
                    "Review the program, model and audio access before starting whisper.cpp."
                );
                let cli: Whisper = serde_json::from_value(request["cli"].clone())?;
                ensure!(
                    crate::store::local(&cli.executable) && crate::store::local(&cli.model),
                    "Choose a trusted local executable and a local model."
                );
                Ok(speech::Engine::Whisper(cli))
            }
            _ => bail!("Choose Windows speech or whisper.cpp."),
        }
    }

    fn start(&mut self, request: &Value) -> Result<Value> {
        ensure!(
            request["consent"] == true,
            "Confirm the selected audio source before listening."
        );
        ensure!(
            self.prefs.is_some(),
            "The engine was interrupted. Reopen Captions before listening."
        );
        let source = self
            .sources
            .iter()
            .find(|s| request["source"] == s.id && request["output"] == s.output)
            .context("Refresh and select a specific audio device.")?
            .clone();
        ensure!(
            request["known"] == self.timeline.rows.len(),
            "History changed. Review it before starting."
        );
        let prefs = Preferences::from_request(request)?;
        let engine = self.recognizer(request)?;
        let speech_files = match &engine {
            speech::Engine::Windows(_) => None,
            speech::Engine::Whisper(cli) => Some([
                self.program
                    .as_ref()
                    .context("Choose the trusted speech program first.")?
                    .hold(&cli.executable)?,
                self.model
                    .as_ref()
                    .context("Choose the speech model first.")?
                    .hold(&cli.model)?,
            ]),
        };
        engine.validate()?;
        let updates = Updates::default();
        let start = self.timeline.offset();
        let session = Session::start(
            &updates,
            Request {
                source,
                engine,
                dir: crate::data_dir()?,
                start_ms: start,
                capacity: MAX_PHRASES - self.timeline.rows.len(),
                tuning: Tuning {
                    threshold_db: prefs.threshold,
                    pause_ms: prefs.pause,
                    block_seconds: prefs.block,
                },
            },
        )?;
        self.timeline.begin(start);
        self.live = Some(Live {
            session,
            _speech_files: speech_files,
            updates,
            start,
            closed: false,
            skipped: 0,
            meter: None,
            interim: String::new(),
        });
        self.state(request, None, None)
    }

    fn state(
        &self,
        request: &Value,
        notice: Option<String>,
        error: Option<String>,
    ) -> Result<Value> {
        let known: usize = serde_json::from_value(request["known"].clone())?;
        let rows = &self.timeline.rows;
        let added = rows.get(known..).context("The caption timeline changed.")?;
        Ok(json!({
            "live": self.live.as_ref().map(Live::progress),
            "elapsed": self.timeline.elapsed, "first": self.timeline.first, "added": added,
            "count": rows.len(), "dirty": self.timeline.saved < rows.len(),
            "notice": notice, "error": error
        }))
    }

    fn poll(&mut self, op: &str, request: &Value) -> Result<Value> {
        let mut notice = None;
        let mut error = None;
        if let Some(live) = &mut self.live {
            if op == "stop" {
                live.session.stop();
            } else if op == "cancel" {
                ensure!(
                    request["consent"] == true && (live.closed || live.session.stopping()),
                    "Stop input and confirm discarding unfinished audio first."
                );
                live.session.cancel();
            }
            if let Some(result) = live.drain(&mut self.timeline) {
                let count = self.timeline.rows.len() - self.timeline.first;
                if let Err(e) = result {
                    error = Some(format!("{e:#}"));
                } else if live.session.cancelled() {
                    notice = Some(
                        "Pending audio cancelled. Completed captions remain available.".into(),
                    );
                } else if count == 0 {
                    notice = Some("No final captions. Check the input and speech language, or lower the threshold.".into());
                } else {
                    notice = Some(format!("Stopped · {count} new captions."));
                }
                self.live = None;
                self.timeline.elapsed = self.timeline.offset();
            }
        }
        self.state(request, notice, error)
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"]
            .as_str()
            .context("Choose a Captions command.")?;
        match op {
            "poll" | "stop" | "cancel" if self.prefs.is_none() => {
                return Ok(json!({"interrupted":true}));
            }
            "poll" | "stop" | "cancel" => return self.poll(op, request),
            "copy" => return Ok(json!(self.timeline.matches(request)?)),
            "saveSettings" => return self.save_preferences(request),
            _ => ensure!(
                self.live.is_none(),
                "Stop input and finish recognition first."
            ),
        }
        match op {
            "init" => self.init(),
            "refresh" => self.refresh(request),
            "inspectFile" => self.inspect_file(request),
            "start" => self.start(request),
            "export" => self.timeline.export(request),
            "clear" => {
                ensure!(
                    request["consent"] == true && request["count"] == self.timeline.rows.len(),
                    "Review and confirm clearing the current history."
                );
                self.timeline = Timeline::default();
                self.state(&json!({"known":0}), None, None)
            }
            _ => bail!("Unknown Captions command."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrase(start: u64, text: &str) -> Phrase {
        Phrase {
            start,
            end: start + 300,
            text: text.into(),
        }
    }

    #[test]
    fn profile_lock_excludes_concurrent_preview_until_released() -> Result<()> {
        let path = tempfile::NamedTempFile::new_in(std::env::current_dir()?)?;
        let first = Engine::lock_profile(path.path())?;
        assert!(Engine::lock_profile(path.path()).is_err());
        drop(first);
        drop(Engine::lock_profile(path.path())?);
        Ok(())
    }

    #[test]
    fn invalid_display_prefs_need_explicit_repair_and_unchanged_source() -> Result<()> {
        let path = tempfile::NamedTempFile::new_in(std::env::current_dir()?)?.into_temp_path();
        let mut engine = Engine::default();
        std::fs::write(&path, b"not settings")?;
        assert!(engine.load_preferences(&path).is_some());
        let prefs = Preferences {
            size: 40,
            ..Default::default()
        };
        let mut request = json!({"preferences":prefs});
        assert!(engine.write_preferences(&path, &request).is_err());
        assert_eq!(std::fs::read(&path)?, b"not settings");
        request["repair"] = json!(true);
        std::fs::write(&path, b"changed since review")?;
        assert!(engine.write_preferences(&path, &request).is_err());
        assert!(engine.load_preferences(&path).is_some());
        engine.write_preferences(&path, &request)?;
        assert!(engine.load_preferences(&path).is_none());
        assert_eq!(engine.prefs, Some(prefs));
        assert!(!engine.repair_settings);
        Ok(())
    }

    #[test]
    fn speech_file_review_rejects_scripts_shares_and_unknown_kinds() {
        let mut engine = Engine::default();
        for (kind, path) in [
            ("program", r"C:\speech\whisper-cli.cmd"),
            ("program", r"C:\speech\substitute.exe"),
            ("model", r"\\remote\speech\model.bin"),
            ("model", r"C:\speech\..\model.bin"),
            ("model", r"C:\speech\model.txt"),
            ("unknown", r"C:\speech\model.bin"),
        ] {
            assert!(
                engine
                    .handle(&json!({"op":"inspectFile", "kind":kind, "path":path}))
                    .is_err()
            );
        }
        assert!(engine.live.is_none());
    }

    #[test]
    fn model_review_survives_invalid_replacement_and_rechecks_the_file() -> Result<()> {
        let mut engine = Engine::default();
        let fixture = tempfile::Builder::new()
            .suffix(".bin")
            .tempfile_in(std::env::current_dir()?)?
            .into_temp_path();
        let path = fixture.to_path_buf();
        let request = json!({"op":"inspectFile","kind":"model","path":path});
        assert!(engine.handle(&request).is_err());
        std::fs::write(&path, b"offline model fixture")?;
        let review = engine.handle(&request)?;
        assert_eq!(review["bytes"], 21);
        assert!(
            engine
                .handle(&json!({"op":"inspectFile","kind":"model","path":"invalid"}))
                .is_err()
        );
        let selected = engine.model.as_ref().context("Expected reviewed model.")?;
        assert!(selected.hold(&path.with_extension("other.bin")).is_err());
        let guard = selected.hold(&path)?;
        assert!(std::fs::write(&path, b"replacement").is_err());
        drop(guard);
        std::fs::write(&path, b"replacement")?;
        assert!(selected.hold(&path).is_err());
        assert!(engine.live.is_none());
        Ok(())
    }

    #[test]
    fn device_reads_capture_and_external_program_require_separate_review() {
        let mut captions = Engine::default();
        assert!(captions.handle(&json!({"op":"refresh"})).is_err());
        for output in [true, false] {
            let error = captions
                .handle(&json!({"op":"start","source":"synthetic","output":output}))
                .unwrap_err();
            assert!(error.to_string().contains("Confirm"));
        }
        assert!(
            captions
                .recognizer(&json!({"engine":"whisper","consent":true}))
                .is_err()
        );
        assert!(captions.live.is_none());
    }

    #[test]
    fn incremental_history_appends_without_wall_clock_gaps_and_rejects_stale_clear() -> Result<()> {
        let mut captions = Engine::default();
        captions.timeline.append(vec![phrase(70, "first")]);
        let start = captions.timeline.offset();
        assert_eq!(start, 370);
        captions.timeline.begin(start);
        captions.timeline.append(vec![phrase(390, "second")]);
        let state = captions.state(&json!({"known":1}), None, None)?;
        assert_eq!(state["first"], 1);
        assert_eq!(
            state["added"],
            json!([{"start":390,"end":690,"text":"second"}])
        );
        assert!(
            captions
                .handle(&json!({"op":"clear","count":1,"consent":true}))
                .is_err()
        );
        let reset = captions.handle(&json!({"op":"clear","count":2,"consent":true}))?;
        assert_eq!(reset["elapsed"], 0);
        assert_eq!(reset["count"], 0);
        Ok(())
    }

    #[test]
    fn reject_stale_exports_and_invalid_copy_selections_without_losing_history() -> Result<()> {
        let mut captions = Engine::default();
        captions
            .timeline
            .append(vec![phrase(0, "first"), phrase(700, "second")]);
        for indices in [json!([]), json!([1, 0]), json!([0, 0]), json!([2])] {
            assert!(
                captions
                    .handle(&json!({"op":"copy","indices":indices}))
                    .is_err()
            );
        }
        let folder = std::env::current_dir()?;
        let mut request =
            json!({"op":"export","path":folder.join("captions.srt"),"format":"srt","count":1});
        assert!(captions.handle(&request).is_err());
        request["count"] = json!(2);
        for invalid in ["NUL.srt", "LPT1.data.srt", "COM².srt", "captions.txt"] {
            request["path"] = json!(folder.join(invalid));
            assert!(captions.handle(&request).is_err());
        }
        assert_eq!(captions.timeline.saved, 0);
        assert_eq!(captions.timeline.rows.len(), 2);
        Ok(())
    }

    #[test]
    fn copy_filters_but_new_file_export_retains_all_timed_phrases() -> Result<()> {
        let mut captions = Engine::default();
        captions
            .timeline
            .append(vec![phrase(10, "first"), phrase(1250, "café & tea")]);
        let copied = captions.handle(&json!({"op":"copy","indices":[1],"times":true}))?;
        assert_eq!(copied, "[00:00:01] café & tea\r\n");
        let path =
            std::env::current_dir()?.join(format!(".captions-test-{}.vtt", std::process::id()));
        let request = json!({"op":"export","path":path,"format":"vtt","count":2});
        captions.handle(&request)?;
        assert!(captions.handle(&request).is_err());
        let text = std::fs::read_to_string(&path)?;
        std::fs::remove_file(path)?;
        assert!(text.contains("00:00:00.010 --> 00:00:00.310\r\nfirst"));
        assert!(text.contains("00:00:01.250 --> 00:00:01.550\r\ncafé &amp; tea"));
        assert_eq!(captions.timeline.saved, 2);
        Ok(())
    }

    #[test]
    fn detection_limits_and_profile_shape_prevent_accidental_capture_settings() {
        let mut preferences = json!(Preferences::default());
        preferences["block"] = json!(0);
        assert!(Preferences::from_request(&json!({"preferences": preferences})).is_err());
        preferences["block"] = json!(5);
        preferences["device"] = json!("session-only");
        assert!(Preferences::from_request(&json!({"preferences": preferences})).is_err());
    }
}
