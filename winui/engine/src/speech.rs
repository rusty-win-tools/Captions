use crate::{audio, files, sapi};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Serialize)]
pub struct Phrase {
    pub start: u64,
    pub end: u64,
    pub text: String,
}

pub enum Engine {
    Windows(sapi::Engine),
    Whisper(Whisper),
}

impl Engine {
    pub fn validate(&self) -> Result<()> {
        if let Self::Whisper(cli) = self {
            cli.validate()?;
        }
        Ok(())
    }

    pub fn run(
        &self,
        pcm: &[i16],
        dir: &Path,
        cancel: &AtomicBool,
        preview: impl FnMut(&str),
    ) -> Result<Vec<Phrase>> {
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let mut phrases = match self {
            Self::Windows(engine) => sapi::recognize(engine, pcm, cancel, preview)?,
            Self::Whisper(cli) => cli.run(pcm, dir, cancel)?,
        };
        let duration = (pcm.len() as u64).div_ceil(16);
        for p in &mut phrases {
            p.end = p.end.min(duration);
            ensure!(p.start < p.end, "Invalid caption timing from recognizer.");
        }
        Ok(phrases)
    }
}

pub const LANGUAGES: &str = "auto en af sq am ar hy as az ba eu be bn bs br bg my yue ca zh hr cs \
    da nl et fo fi fr gl ka de el gu ht ha haw he hi hu is id it ja jw kn kk km ko lo la lv ln lt \
    lb mk mg ms ml mt mi mr mn ne no nn oc ps fa pl pt pa ro ru sa sr sn sd si sk sl so es su sw \
    sv tl tg ta tt te th bo tr tk uk ur uz vi cy yi yo";

#[derive(Deserialize)]
pub struct Whisper {
    pub executable: PathBuf,
    pub model: PathBuf,
    language: String,
    translate: bool,
}

#[derive(Deserialize)]
struct Transcript {
    transcription: Vec<Segment>,
}

#[derive(Deserialize)]
struct Segment {
    text: String,
    offsets: Offsets,
}

#[derive(Deserialize)]
struct Offsets {
    from: u64,
    to: u64,
}

fn phrases(bytes: &[u8]) -> Result<Vec<Phrase>> {
    let transcript: Transcript = serde_json::from_slice(bytes)
        .context("Expected whisper.cpp JSON output with millisecond offsets.")?;
    let mut result = Vec::new();
    for segment in transcript.transcription {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        ensure!(
            !text.contains('\0') && segment.offsets.from < segment.offsets.to,
            "Invalid whisper.cpp segment."
        );
        result.push(Phrase {
            start: segment.offsets.from,
            end: segment.offsets.to,
            text: text.to_owned(),
        });
    }
    Ok(result)
}

fn diagnostic(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Check the model, language and CLI dependencies.")
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect()
}

impl Whisper {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.executable
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("whisper-cli.exe"))
                && files::extension(&self.model) == "bin",
            "Choose a trusted local whisper-cli.exe and a .bin model."
        );
        ensure!(
            LANGUAGES
                .split_whitespace()
                .any(|code| code == self.language),
            "Choose a supported spoken language."
        );
        let name = self
            .model
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        ensure!(
            !(name.contains(".en.") || name.contains(".en-"))
                || (!self.translate && matches!(self.language.as_str(), "en" | "auto")),
            "Choose a multilingual model instead of an English-only .en model."
        );
        ensure!(
            !self.translate || !name.contains("turbo"),
            "Use a non-turbo model for translation."
        );
        files::local_file(&self.executable)?;
        files::local_file(&self.model)
    }

    fn command(&self, folder: &Path) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .current_dir(folder)
            .arg("-m")
            .arg(&self.model)
            .args([
                "-l",
                &self.language,
                "-f",
                "speech.wav",
                "-oj",
                "-of",
                "result",
                "-np",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(0x0800_0000);
        if self.translate {
            command.arg("-tr");
        }
        command
    }

    fn run(&self, pcm: &[i16], dir: &Path, cancel: &AtomicBool) -> Result<Vec<Phrase>> {
        let scratch = tempfile::Builder::new()
            .prefix("speech-")
            .tempdir_in(dir)
            .context("Could not create a private speech folder.")?;
        let folder = scratch.path();
        fs::write(folder.join("speech.wav"), audio::wave(pcm)?)?;
        let log = folder.join("diagnostic.txt");
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let mut child = self
            .command(folder)
            .stderr(fs::File::create(&log)?)
            .spawn()
            .context("Cannot launch whisper-cli.exe. Check the selected program and its DLLs.")?;
        let started = Instant::now();
        let timeout = Duration::from_secs(120 + (pcm.len() / audio::RATE) as u64 * 8);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if !cancel.load(Ordering::Relaxed) && started.elapsed() < timeout => {
                    thread::sleep(Duration::from_millis(40));
                }
                other => {
                    let _ = child.kill();
                    let _ = child.wait();
                    other.context("Could not check whisper.cpp progress.")?;
                    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
                    bail!("whisper.cpp timed out. Try a smaller model.");
                }
            }
        };
        if !status.success() {
            let bytes = files::read_limited(&log, 1_048_576).unwrap_or_default();
            bail!("whisper.cpp failed ({status}): {}", diagnostic(&bytes));
        }
        let bytes = files::read_limited(&folder.join("result.json"), 8 * 1_048_576)
            .context("No result file. Use a whisper.cpp CLI with JSON output (-oj) support.")?;
        let result = phrases(&bytes)?;
        scratch.close().context(
            "Could not remove the speech working folder. Check the Captions data directory.",
        )?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_cli_reports_only_the_last_bounded_diagnostic() {
        assert_eq!(
            diagnostic(b"setup\r\ninvalid model\0\r\n  "),
            "invalid model"
        );
        assert_eq!(diagnostic("é".repeat(420).as_bytes()).chars().count(), 300);
        assert!(!diagnostic(b"  \n").is_empty());
    }

    #[test]
    fn offsets_and_unicode_survive_cli_json_and_bad_segments_fail() -> Result<()> {
        let json = r#"{"transcription":[{"offsets":{"from":50,"to":1250},"text":"  Grüße! "}]}"#;
        let rows = phrases(json.as_bytes())?;
        assert_eq!(
            rows,
            [Phrase {
                start: 50,
                end: 1250,
                text: "Grüße!".into()
            }]
        );
        assert!(phrases(json.replace("1250", "50").as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn translation_rejects_english_models_and_preserves_argument_boundaries() {
        let mut cli = Whisper {
            executable: r"C:\Speech Tools\whisper-cli.exe".into(),
            model: r"C:\Local Models\ggml-tiny.en.bin".into(),
            language: "es".into(),
            translate: true,
        };
        assert!(
            cli.validate()
                .unwrap_err()
                .to_string()
                .contains("multilingual")
        );
        cli.model = r"C:\Local Models\small & medium.bin".into();
        let command = cli.command(Path::new("."));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args[1], cli.model);
        assert!(args.contains(&std::ffi::OsStr::new("-tr")));
        assert_eq!(args[3], "es");
    }
}
