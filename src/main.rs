#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod capture;
mod files;
mod history;
mod sapi;
mod scripts;
mod session;
mod speech;

use anyhow::{Context as _, Result};
use capture::{Meter, Source, Tuning};
use history::Format;
use pulse_ui::{self as ui, Shell, eframe, egui::*};
use serde::{Deserialize, Serialize};
use session::{Request, Session, Update};
use speech::{Phrase, Setup};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::Duration,
};

fn main() {
    ui::run("Captions", |cc, shell| App::new(&cc.egui_ctx, shell));
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(default)]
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
    fn checked(mut self) -> Self {
        self.size = self.size.clamp(18, 72);
        self.phrases = self.phrases.clamp(1, 6);
        self.theme = self.theme.min(3);
        self.threshold = self.threshold.clamp(-65, -20);
        self.pause = self.pause.clamp(240, 1100);
        self.block = self.block.clamp(2, 15);
        self
    }

    fn colors(self, t: ui::Palette) -> (Color32, Color32) {
        match self.theme {
            1 => (Color32::BLACK, Color32::WHITE),
            2 => (Color32::BLACK, Color32::from_rgb(255, 232, 94)),
            3 => (Color32::WHITE, Color32::BLACK),
            _ => (t.panel, t.ink),
        }
    }
}

type Devices = (Result<Vec<Source>>, Result<Vec<sapi::Engine>>);
type Save = Receiver<Result<(PathBuf, usize)>>;

#[derive(Clone, Copy)]
enum Confirm {
    Clear,
    Close,
}

struct App {
    shell: Shell,
    page: usize,
    prefs: Preferences,
    setup: Setup,
    devices: Option<Receiver<Devices>>,
    sources: Vec<Source>,
    output: bool,
    device: String,
    job: Option<Session>,
    input_closed: bool,
    meter: Option<Meter>,
    draft: String,
    skipped: usize,
    first_line: usize,
    start_ms: u64,
    elapsed: u64,
    lines: Vec<Arc<Phrase>>,
    selected: Option<usize>,
    filter: String,
    matches: Vec<usize>,
    format: Format,
    show_stamps: bool,
    saved: usize,
    saving: Option<Save>,
    floating: bool,
    error: Option<String>,
    confirm: Option<Confirm>,
    closing: bool,
    allow_close: bool,
}

impl App {
    fn new(ctx: &Context, shell: Shell) -> Self {
        let path = shell.dir.join("display.json");
        let mut error = None;
        let prefs = if path.exists() {
            files::read_limited(&path, 8192)
                .and_then(|bytes| Ok(serde_json::from_slice::<Preferences>(&bytes)?.checked()))
                .unwrap_or_else(|e| {
                    error = Some(format!(
                        "Could not load display settings. Using defaults. {e:#}"
                    ));
                    Preferences::default()
                })
        } else {
            Preferences::default()
        };
        let mut app = Self {
            shell,
            page: 0,
            prefs,
            setup: Setup::default(),
            devices: None,
            sources: Vec::new(),
            output: false,
            device: String::new(),
            job: None,
            input_closed: false,
            meter: None,
            draft: String::new(),
            skipped: 0,
            first_line: 0,
            start_ms: 0,
            elapsed: 0,
            lines: Vec::new(),
            selected: None,
            filter: String::new(),
            matches: Vec::new(),
            format: Format::Text,
            show_stamps: true,
            saved: 0,
            saving: None,
            floating: false,
            error,
            confirm: None,
            closing: false,
            allow_close: false,
        };
        app.refresh(ctx);
        app
    }

    fn refresh(&mut self, ctx: &Context) {
        if self.job.is_some() || self.devices.is_some() {
            return;
        }
        let (send, recv) = mpsc::channel();
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("Caption sources".into())
            .spawn(move || {
                let _ = send.send((capture::sources(), sapi::engines()));
                ctx.request_repaint();
            }) {
            Ok(_) => self.devices = Some(recv),
            Err(e) => self.error = Some(format!("Cannot refresh devices: {e}")),
        }
    }

    fn source(&self) -> Option<&Source> {
        self.sources
            .iter()
            .find(|s| s.output == self.output && s.id == self.device)
    }

    fn start(&mut self, ctx: &Context) -> Result<()> {
        let source = self
            .source()
            .context("Select a specific audio device first.")?
            .clone();
        let prefs = self.prefs;
        let start_ms = self.elapsed.max(self.lines.last().map_or(0, |p| p.end));
        let request = Request {
            source,
            engine: self.setup.engine()?,
            dir: self.shell.dir.clone(),
            tuning: Tuning {
                threshold_db: prefs.threshold,
                block_seconds: prefs.block,
                pause_ms: prefs.pause,
            },
            start_ms,
            capacity: session::MAX_PHRASES.saturating_sub(self.lines.len()),
        };
        self.job = Some(Session::start(ctx, request)?);
        self.error = None;
        self.input_closed = false;
        self.start_ms = start_ms;
        self.first_line = self.lines.len();
        self.skipped = 0;
        self.meter = None;
        self.draft.clear();
        ctx.send_viewport_cmd(ViewportCommand::Title(
            "Listening  ·  Rusty Captions".into(),
        ));
        Ok(())
    }

    fn toggle(&mut self, ctx: &Context) {
        if let Some(job) = &self.job {
            job.stop();
        } else if self.page == 0
            && self.devices.is_none()
            && self.saving.is_none()
            && let Err(e) = self.start(ctx)
        {
            self.error = Some(format!("{e:#}"));
        }
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(rx) = &self.devices {
            match rx.try_recv() {
                Ok((sources, languages)) => {
                    self.setup.update(languages);
                    self.sources = sources.unwrap_or_else(|e| {
                        self.error = Some(format!("{e:#}"));
                        Vec::new()
                    });
                    if self.source().is_none() {
                        self.device.clear();
                    }
                    self.devices = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("Cannot refresh audio devices. Please retry.".into());
                    self.devices = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.saving {
            match rx.try_recv() {
                Ok(result) => {
                    match result {
                        Ok((path, count)) => {
                            self.saved = count;
                            self.shell
                                .notice(format!("Exported {count} captions to {}", path.display()));
                        }
                        Err(e) => self.error = Some(format!("Export failed: {e:#}")),
                    }
                    self.saving = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("Export interrupted. Check the destination folder.".into());
                    self.saving = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(job) = &self.job {
            if let Some(meter) = job.meter.take() {
                self.elapsed = self.start_ms + meter.elapsed;
                self.meter = Some(meter);
            }
            if let Some(text) = job.preview.take() {
                scripts::observe(ctx, &text);
                self.draft = text;
            }
            let mut finished = None;
            let mut filter = ui::TextFilter::new(self.filter.trim());
            loop {
                match job.updates.try_recv() {
                    Ok(Update::Phrases(batch)) => {
                        if batch.is_empty() {
                            self.skipped += 1;
                        }
                        for phrase in batch {
                            scripts::observe(ctx, &phrase.text);
                            if filter.matches(&phrase.text) {
                                self.matches.push(self.lines.len());
                            }
                            self.lines.push(Arc::new(phrase));
                        }
                    }
                    Ok(Update::InputClosed) => self.input_closed = true,
                    Ok(Update::Finished(result)) => {
                        finished = Some(result);
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        finished = Some(Err(anyhow::anyhow!(
                            "Speech processing interrupted. Please retry."
                        )));
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            if let Some(result) = finished {
                let count = self.lines.len() - self.first_line;
                if let Err(e) = result {
                    self.error = Some(format!("{e:#}"));
                } else if job.cancelled() {
                    self.shell.notice(
                        "Cancelled pending audio. Completed captions are still in history.",
                    );
                } else if count == 0 {
                    self.error = Some("No words recognized. Check the device, input level and speech language. For quiet audio lower the threshold under Speech.".into());
                } else {
                    self.shell
                        .notice(format!("Stopped  ·  {count} new captions"));
                }
                self.job = None;
                self.draft.clear();
                self.elapsed = self.lines.last().map_or(0, |p| self.elapsed.max(p.end));
                ctx.send_viewport_cmd(ViewportCommand::Title("Rusty Captions".into()));
            }
        }
        if self.job.is_some() || self.saving.is_some() || self.devices.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    fn copy(&mut self, selected: Option<usize>) {
        let content = if let Some(i) = selected {
            self.lines[i].text.clone()
        } else {
            history::render(
                self.matches.iter().map(|&i| &*self.lines[i]),
                Format::Text,
                self.show_stamps,
            )
        };
        if content.is_empty() {
            return;
        }
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(content)) {
            Ok(()) => self.shell.notice("Copied to clipboard"),
            Err(e) => {
                self.error = Some(format!(
                    "Cannot copy. Close other clipboard tools and retry. {e}"
                ))
            }
        }
    }

    fn export(&mut self, ctx: &Context) {
        if self.job.is_some() || self.saving.is_some() || self.lines.is_empty() {
            return;
        }
        let format = self.format;
        let ext = format.ext();
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export all captions to a new file")
            .add_filter("Captions", &[ext])
            .set_file_name(format!("Captions.{ext}"))
            .save_file()
        else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let lines = self.lines.clone();
        let times = self.show_stamps;
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("Caption export".into())
            .spawn(move || {
                let result = files::destination(path, ext).and_then(|path| {
                    let text = history::render(lines.iter().map(Arc::as_ref), format, times);
                    files::save_new(&path, text.as_bytes())?;
                    Ok((path, lines.len()))
                });
                let _ = tx.send(result);
                ctx.request_repaint();
            }) {
            Ok(_) => self.saving = Some(rx),
            Err(e) => self.error = Some(format!("Cannot start export: {e}")),
        }
    }

    fn status(&self) -> &'static str {
        match &self.job {
            Some(job) if job.cancelled() => "Cancelling",
            Some(job) if self.input_closed || job.stopping() => "Finishing",
            Some(_) if self.meter.is_none() => "Opening device",
            Some(_) if self.meter.as_ref().is_some_and(|m| m.speech) => "Speech detected",
            Some(_) => "Listening",
            None if self.saving.is_some() => "Exporting",
            None if self.devices.is_some() => "Refreshing",
            None => "Input off",
        }
    }

    fn stop_controls(&self, ui: &mut Ui) {
        let Some(job) = &self.job else { return };
        if job.cancelled() {
            ui.spinner();
        } else if job.stopping() || self.input_closed {
            if ui
                .button("Cancel pending")
                .on_hover_text("Discard only audio still waiting for recognition")
                .clicked()
            {
                job.cancel();
            }
        } else if ui::primary(ui, self.shell.t, "Stop")
            .on_hover_text("Stop input, then finish recognition  ·  Ctrl+Space")
            .clicked()
        {
            job.stop();
        }
    }

    fn source_panel(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui::panel(ui, t, |ui| {
            ui.horizontal_wrapped(|ui| {
                let before = self.output;
                ui.selectable_value(&mut self.output, false, "Microphone");
                ui.selectable_value(&mut self.output, true, "System output");
                if self.output != before {
                    self.device.clear();
                }
                if ui
                    .add_enabled(self.devices.is_none(), Button::new("Refresh devices"))
                    .clicked()
                {
                    self.error = None;
                    self.refresh(ui.ctx());
                }
            });
            if self.devices.is_some() {
                ui.label(ui::small(
                    t,
                    "Checking active devices and installed speech languages…",
                ));
            } else if !self.sources.iter().any(|s| s.output == self.output) {
                ui.colored_label(
                    t.warning,
                    "No active device of this type. Connect or enable one, then refresh.",
                );
            } else {
                ComboBox::from_id_salt("device")
                    .width((ui.available_width() - 12.).min(650.))
                    .selected_text(
                        self.source()
                            .map_or_else(|| "Select an audio device…".into(), Source::label),
                    )
                    .truncate()
                    .show_ui(ui, |ui| {
                        for source in self.sources.iter().filter(|d| d.output == self.output) {
                            ui.selectable_value(
                                &mut self.device,
                                source.id.clone(),
                                source.label(),
                            )
                            .on_hover_text(&source.id);
                        }
                    });
            }
            if self.output {
                ui.label(ui::small(t, "Loopback includes all sound played on this output, including calls and alerts. Only start with permission."));
            } else {
                ui.label(ui::small(t, "Start listens only to this input. Anyone nearby may be heard. Obtain permission first."));
            }
            ui.horizontal(|ui| {
                if ui.button("Speech settings").clicked() {
                    self.page = 1;
                }
                ui.add(Label::new(self.setup.description()).truncate())
                    .on_hover_text(self.setup.description());
            });
        });
    }

    fn caption_card(&self, ui: &mut Ui, height: f32, floating: bool) {
        let prefs = self.prefs;
        let (background, ink) = prefs.colors(self.shell.t);
        Frame::NONE
            .fill(background)
            .corner_radius(12)
            .inner_margin(12.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let height = (height - 24.).max(52.);
                ui.set_min_height(height);
                let start = self
                    .lines
                    .len()
                    .saturating_sub(prefs.phrases)
                    .max(self.first_line);
                ScrollArea::vertical()
                    .id_salt(("captions", floating))
                    .stick_to_bottom(true)
                    .max_height(height)
                    .show(ui, |ui| {
                        if start == self.lines.len() && self.draft.is_empty() {
                            let hint = if self.job.is_some() {
                                "Waiting for speech…"
                            } else {
                                "Captions appear here when you start."
                            };
                            ui.label(RichText::new(hint).size(21.).color(ink.gamma_multiply(0.8)));
                        }
                        let font = if prefs.bold {
                            ui::bold(prefs.size as f32)
                        } else {
                            FontId::proportional(prefs.size as f32)
                        };
                        for line in &self.lines[start..] {
                            let text = if prefs.times {
                                format!("{}   {}", files::clock(line.start), line.text)
                            } else {
                                line.text.clone()
                            };
                            ui.add(
                                Label::new(RichText::new(text).font(font.clone()).color(ink))
                                    .wrap()
                                    .selectable(true),
                            );
                        }
                        if !self.draft.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(&self.draft)
                                        .font(font)
                                        .color(ink.gamma_multiply(0.75))
                                        .italics(),
                                )
                                .wrap(),
                            );
                        }
                    });
            });
    }

    fn listen_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui::header(ui, "Live captions", |ui| {
            if self.job.is_none() {
                ui.add_enabled_ui(
                    self.devices.is_none() && self.saving.is_none() && self.source().is_some(),
                    |ui| {
                        if ui::primary(ui, t, "Start")
                            .on_hover_text("Listen on the selected device  ·  Ctrl+Space")
                            .clicked()
                        {
                            self.toggle(ui.ctx());
                        }
                    },
                );
            }
            if ui
                .button(if self.floating {
                    "Hide window"
                } else {
                    "Float captions"
                })
                .on_hover_text("Ctrl+L")
                .clicked()
            {
                self.floating = !self.floating;
            }
        });
        ScrollArea::vertical().id_salt("listen").show(ui, |ui| {
            if let Some(job) = &self.job {
                ui::panel(ui, t, |ui| {
                    if let Some(source) = self.source() {
                        let kind = if source.output {
                            "System output"
                        } else {
                            "Microphone"
                        };
                        ui.add(
                            Label::new(ui::section(format!("{kind}  ·  {}", source.name)))
                                .truncate(),
                        );
                    }
                    let queued = job.queued.load(Ordering::Relaxed);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(ui::small(t, self.setup.description()));
                        ui.label(ui::small(
                            t,
                            format!("{queued} blocks pending  ·  {} without words", self.skipped),
                        ));
                    });
                    if let Some(meter) = &self.meter {
                        let db = 20. * meter.level.max(0.0001).log10();
                        let color = if db > -1. { t.warning } else { t.series[0] };
                        ui::meter(ui, t, (db + 80.) / 80., color);
                        let detail = if self.input_closed {
                            "Input closed".into()
                        } else if meter.level == 0. {
                            "No signal  ·  Check the source or play audio on the selected output"
                                .into()
                        } else {
                            format!(
                                "Peak {db:.0} dBFS  ·  Speech threshold {} dBFS",
                                self.prefs.threshold
                            )
                        };
                        ui.label(ui::small(t, detail));
                        if meter.gaps > 0 {
                            ui.colored_label(
                                t.warning,
                                format!("{} audio discontinuities reported by Windows", meter.gaps),
                            );
                        }
                    }
                });
            } else {
                self.source_panel(ui);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(ui::section("Caption view"));
                if ui.button("Appearance").clicked() {
                    self.page = 3;
                }
                if ui
                    .add_enabled(!self.lines.is_empty(), Button::new("Copy latest"))
                    .clicked()
                {
                    self.copy(self.lines.len().checked_sub(1));
                }
                if ui
                    .button(format!("History  ·  {}", self.lines.len()))
                    .clicked()
                {
                    self.page = 2;
                }
            });
            self.caption_card(ui, (ui.available_height() - 8.).max(145.), false);
        });
    }

    fn speech_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui::header(ui, "Speech", |ui| {
            if ui.button("Back to live").clicked() {
                self.page = 0;
            }
        });
        ScrollArea::vertical().id_salt("speech").show(ui, |ui| {
            if self.job.is_some() { ui.label("Stop listening to change the source, language or recognition settings."); }
            ui.add_enabled_ui(self.job.is_none() && self.devices.is_none(), |ui| {
                ui::panel(ui, t, |ui| {
                    ui.label(ui::section("Recognition & translation"));
                    if self.setup.ui(ui, t) { self.refresh(ui.ctx()); }
                });
                ui::panel(ui, t, |ui| {
                    ui.label(ui::section("Speech detection"));
                    ui.add(Slider::new(&mut self.prefs.threshold, -65..=-20).suffix(" dBFS").text("Speech threshold"));
                    ui.add(Slider::new(&mut self.prefs.pause, 240..=1100).step_by(20.).suffix(" ms").text("Pause to finish a phrase"));
                    ui.add(Slider::new(&mut self.prefs.block, 2..=15).suffix(" s").text("Maximum audio block"));
                    ui.label(ui::small(t, "Lower the threshold for quiet voices. Short blocks reduce delay but may cut words; longer blocks provide more context. Each whisper.cpp block starts a new CLI process."));
                    self.settings_buttons(ui);
                });
            });
        });
    }

    fn settings_buttons(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Save display & detection").clicked() {
                let prefs = serde_json::to_vec(&self.prefs)
                    .map_err(std::io::Error::other)
                    .and_then(|bytes| ui::save(&self.shell.dir.join("display.json"), bytes));
                match prefs {
                    Ok(()) => self
                        .shell
                        .notice("Saved. Device, CLI and model choices are session-only."),
                    Err(e) => self.error = Some(format!("Cannot save preferences: {e}")),
                }
            }
            if ui
                .add_enabled(self.job.is_none(), Button::new("Restore defaults"))
                .clicked()
            {
                self.prefs = Preferences::default();
            }
        });
    }

    fn display_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui::header(ui, "Appearance", |ui| {
            if ui
                .button(if self.floating {
                    "Hide window"
                } else {
                    "Float captions"
                })
                .clicked()
            {
                self.floating = !self.floating;
            }
        });
        ScrollArea::vertical().id_salt("display").show(ui, |ui| {
            ui::panel(ui, t, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (i, name) in ["App theme", "White on black", "Yellow on black", "Black on white"].iter().enumerate() {
                        ui.selectable_value(&mut self.prefs.theme, i, *name);
                    }
                });
                ui.add(Slider::new(&mut self.prefs.size, 18..=72).suffix(" pt").text("Text size"));
                ui.add(Slider::new(&mut self.prefs.phrases, 1..=6).text("Recent phrases"));
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.prefs.bold, "Semibold");
                    ui.checkbox(&mut self.prefs.times, "Timestamps");
                    ui.checkbox(&mut self.prefs.pinned, "Float always on top");
                });
                self.settings_buttons(ui);
            });
            self.caption_card(ui, 190., false);
            ui.label(ui::small(t, "Resize or move the floating window using its native frame. Closing it hides only the view, not the audio session."));
        });
    }

    fn history_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui::header(ui, "History", |ui| {
            if ui
                .add_enabled(
                    !self.lines.is_empty() && self.job.is_none() && self.saving.is_none(),
                    Button::new("Clear…"),
                )
                .clicked()
            {
                self.confirm = Some(Confirm::Clear);
            }
            if ui
                .add_enabled(!self.matches.is_empty(), Button::new("Copy matches"))
                .clicked()
            {
                self.copy(None);
            }
        });
        if self.lines.is_empty() {
            ui::empty(
                ui,
                t,
                "\u{e81c}",
                "No completed captions",
                "Choose an input on Live and press Start. Completed phrases remain here until cleared or closed.",
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.format, Format::Text, "TXT");
            ui.selectable_value(&mut self.format, Format::Srt, "SRT");
            ui.selectable_value(&mut self.format, Format::Vtt, "VTT");
            ui.checkbox(&mut self.show_stamps, "Times in plain text");
            ui.add_enabled_ui(self.job.is_none() && self.saving.is_none(), |ui| {
                if ui::primary(ui, t, "Export all…")
                    .on_hover_text("Save as a new file  ·  Ctrl+E")
                    .clicked()
                {
                    self.export(ui.ctx());
                }
            });
        });
        if self.job.is_some() {
            ui.label(ui::small(
                t,
                "Stop input to export. Search and copy remain available.",
            ));
        }
        let before = self.filter.clone();
        ui::filter_bar(
            ui,
            t,
            &mut self.filter,
            "Find a phrase  ·  Ctrl+F",
            &format!("{} of {}", self.matches.len(), self.lines.len()),
        );
        if before != self.filter {
            let mut query = ui::TextFilter::new(self.filter.trim());
            self.matches = self
                .lines
                .iter()
                .enumerate()
                .filter_map(|(i, p)| query.matches(&p.text).then_some(i))
                .collect();
            self.selected = None;
        }
        if let Some(i) = self.selected {
            ui.horizontal(|ui| {
                if ui.button("Copy phrase").clicked() {
                    self.copy(Some(i));
                }
                let p = &self.lines[i];
                ui.label(ui::small(
                    t,
                    format!(
                        "{} — {}",
                        files::stamp(p.start, '.'),
                        files::stamp(p.end, '.')
                    ),
                ));
            });
            ScrollArea::vertical()
                .id_salt("full-caption")
                .max_height(70.)
                .show(ui, |ui| {
                    ui.add(Label::new(&self.lines[i].text).wrap().selectable(true));
                });
        }
        if self.matches.is_empty() {
            ui.label("No matches. Try a different phrase or clear the search.");
        } else {
            ScrollArea::vertical()
                .id_salt("history")
                .stick_to_bottom(true)
                .show_rows(ui, ui::ROW, self.matches.len(), |ui, rows| {
                    for r in rows {
                        let i = self.matches[r];
                        let p = &self.lines[i];
                        let response = ui::row(
                            ui,
                            t,
                            &[
                                (&files::clock(p.start), 0.19, Align::Min),
                                (&p.text, 0.81, Align::Min),
                            ],
                            false,
                            self.selected == Some(i),
                        )
                        .on_hover_text(&p.text);
                        if response.clicked() {
                            self.selected = Some(i);
                        }
                    }
                });
        }
    }

    fn help(&self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.heading("Using Captions");
        ScrollArea::vertical().id_salt("help").show(ui, |ui| {
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Local, explicit listening"));
                ui.label("Select a microphone or a playback endpoint. Loopback hears the complete mix for that output. Use only with permission. Press Stop to close the device and finish queued audio, or Cancel pending to discard unfinished blocks.");
                ui.label("Windows uses an offline desktop recognizer and in-memory audio. Optional whisper.cpp receives temporary WAV blocks in local app data. Only select a CLI you trust. History is not saved automatically; the clipboard and exported files are outside this app.");
            });
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Troubleshooting"));
                ui.label("No input? Refresh devices. Check microphone access or confirm which output is playing. Protected streams may be silent. No words? Choose the spoken language, lower the speech threshold, or try a larger model. Behind real time? Use a smaller model or longer audio blocks.");
                ui.label(ui::small(t, "Timestamps use captured session time, not wall time. Later sessions append. Review automated text for mistakes before relying on it."));
            });
            ui::panel(ui, t, |ui| {
                for (key, action) in [("Ctrl+Space", "Start on Live / stop input"), ("Ctrl+L", "Toggle floating captions"),
                    ("Ctrl+Shift+C", "Copy the latest completed phrase"), ("Ctrl+F", "Search history"),
                    ("Ctrl+E", "Export all when stopped"), ("Ctrl+B", "Toggle navigation"), ("F1", "Help")] {
                    ui::property(ui, t, key, action);
                }
            });
        });
    }

    fn overlay(&mut self, ctx: &Context) {
        if !self.floating {
            return;
        }
        let level = if self.prefs.pinned {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        };
        let title = if self.job.is_some() {
            "Live  ·  Rusty Captions"
        } else {
            "Input off  ·  Rusty Captions"
        };
        let builder = ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([750., 230.])
            .with_min_inner_size([430., 150.])
            .with_window_level(level);
        ctx.show_viewport_immediate(
            ViewportId::from_hash_of("caption-window"),
            builder,
            |ctx, _| {
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                    self.floating = false;
                }
                if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space))
                    && let Some(job) = &self.job
                {
                    job.stop();
                }
                CentralPanel::default()
                    .frame(Frame::NONE.fill(self.shell.t.base).inner_margin(8.))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui::badge(ui, self.shell.t, self.status());
                            self.stop_controls(ui);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.checkbox(&mut self.prefs.pinned, "Pin");
                                if ui.small_button("A+").on_hover_text("Larger text").clicked() {
                                    self.prefs.size = (self.prefs.size + 2).min(72);
                                }
                                if ui
                                    .small_button("A−")
                                    .on_hover_text("Smaller text")
                                    .clicked()
                                {
                                    self.prefs.size = (self.prefs.size - 2).max(18);
                                }
                            });
                        });
                        self.caption_card(ui, ui.available_height(), true);
                    });
            },
        );
    }

    fn close_requested(&mut self, ctx: &Context) {
        if self.allow_close {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.job.is_none() && self.saving.is_none() && self.saved >= self.lines.len() {
                self.allow_close = true;
                return;
            }
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
            self.floating = false;
            if let Some(job) = &self.job {
                job.stop();
            }
        }
        if self.closing && self.job.is_none() && self.saving.is_none() {
            self.closing = false;
            if self.saved < self.lines.len() {
                self.confirm = Some(Confirm::Close);
            } else {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn confirmation(&mut self, ctx: &Context) {
        let Some(confirm) = self.confirm else { return };
        let closing = matches!(confirm, Confirm::Close);
        let mut accept = false;
        let title = if closing {
            "Discard unexported captions?"
        } else {
            "Clear all history?"
        };
        let dismiss = ui::dialog(ctx, self.shell.t, title, |ui| {
            ui.label(format!(
                "This removes all {} in-memory captions. Exported files are untouched.",
                self.lines.len()
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Keep history").clicked() {
                    self.page = 2;
                    return true;
                }
                accept = ui
                    .button(if closing {
                        "Discard and close"
                    } else {
                        "Clear all"
                    })
                    .clicked();
                accept
            })
            .inner
        });
        if dismiss {
            self.confirm = None;
        }
        if accept {
            if closing {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                self.lines.clear();
                self.matches.clear();
                self.selected = None;
                self.filter.clear();
                self.saved = 0;
                self.first_line = 0;
                self.elapsed = 0;
                self.meter = None;
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        self.close_requested(ctx);
        if self.allow_close {
            return;
        }
        if self.confirm.is_none() && !self.closing {
            let toggle = ctx.input_mut(|i| {
                let pressed = i.events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Key {
                            key: Key::Space,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                });
                i.consume_key(Modifiers::CTRL, Key::Space) && pressed
            });
            if toggle {
                self.toggle(ctx);
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
                self.floating = !self.floating;
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::C))
                && !self.lines.is_empty()
            {
                self.copy(self.lines.len().checked_sub(1));
            }
            if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::F)) {
                self.page = 2;
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::E)) {
                self.page = 2;
                self.export(ctx);
            }
            if ctx.input(|i| i.key_pressed(Key::F1)) {
                self.page = 4;
            }
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e720}", "Live"),
                ("\u{e8d2}", "Speech"),
                ("\u{e81c}", "History"),
                ("\u{e790}", "Appearance"),
                ("\u{e897}", "Help & privacy"),
            ],
            "Ctrl+Space   Start / stop\nCtrl+L   Float captions",
        );
        let t = self.shell.t;
        ui::body(t).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui::badge(ui, t, self.status());
                ui.monospace(files::clock(self.elapsed));
                if self.job.is_some() {
                    self.stop_controls(ui);
                    ui.label(ui::small(
                        t,
                        if self.output {
                            "System output"
                        } else {
                            "Microphone"
                        },
                    ));
                } else {
                    ui.label(ui::small(t, "Offline  ·  No automatic recording"));
                }
            });
            if let Some(error) = &self.error {
                let mut dismiss = false;
                ui.horizontal_top(|ui| {
                    dismiss = ui.button("Dismiss").clicked();
                    ScrollArea::vertical()
                        .id_salt("error")
                        .max_height(68.)
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(RichText::new(error).color(t.danger))
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                });
                if dismiss {
                    self.error = None;
                }
            }
            match self.page {
                0 => self.listen_page(ui),
                1 => self.speech_page(ui),
                2 => self.history_page(ui),
                3 => self.display_page(ui),
                _ => self.help(ui),
            }
        });
        self.overlay(ctx);
        self.confirmation(ctx);
        self.shell.finish(ctx);
    }
}
