use crate::{
    capture::{self, Chunk, Meter, Source, Tuning},
    speech::{Engine, Phrase},
};
use anyhow::{Context, Result, anyhow, ensure};
use pulse_ui::{Latest, egui};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

pub const MAX_PHRASES: usize = 20_000;

pub enum Update {
    Phrases(Vec<Phrase>),
    InputClosed,
    Finished(Result<()>),
}

pub struct Session {
    pub updates: Receiver<Update>,
    pub meter: Arc<Latest<Meter>>,
    pub preview: Arc<Latest<String>>,
    pub queued: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

pub struct Request {
    pub source: Source,
    pub engine: Engine,
    pub tuning: Tuning,
    pub dir: PathBuf,
    pub start_ms: u64,
    pub capacity: usize,
}

impl Session {
    pub fn start(ctx: &egui::Context, request: Request) -> Result<Self> {
        ensure!(
            request.capacity != 0,
            "Export and clear history before starting another session."
        );
        let (send, updates) = mpsc::channel();
        let meter = Latest::new(ctx);
        let preview = Latest::new(ctx);
        let queued = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let session = Self {
            updates,
            meter: meter.clone(),
            preview: preview.clone(),
            queued: queued.clone(),
            stop: stop.clone(),
            cancel: cancel.clone(),
        };
        let ctx = ctx.clone();
        thread::Builder::new().name("Captions speech".into()).spawn(move || {
            let post = |update| -> Result<()> {
                send.send(update).context("Window closed")?;
                ctx.request_repaint();
                Ok(())
            };
            let result = request.engine.validate().and_then(|()| thread::scope(|scope| -> Result<()> {
                let (tx, rx) = mpsc::sync_channel::<Chunk>(4);
                let capture = thread::Builder::new().name("Captions WASAPI".into()).spawn_scoped(scope, || {
                    let outcome = capture::listen(
                        &request.source, request.tuning, &stop, |m| meter.post(m),
                        |chunk| {
                            if cancel.load(Ordering::Relaxed) { return Ok(()); }
                            queued.fetch_add(1, Ordering::Relaxed);
                            tx.try_send(chunk).map_err(|_| anyhow!(
                                "Recognition cannot keep up. Capture stopped before queuing more audio. Try Windows speech, a smaller model or longer blocks."
                            ))
                        },
                    );
                    drop(tx);
                    let _ = post(Update::InputClosed);
                    outcome
                })?;
                let mut remaining = request.capacity;
                let decoded = (|| -> Result<()> {
                    while !cancel.load(Ordering::Relaxed) {
                        let chunk = match rx.recv_timeout(Duration::from_millis(60)) {
                            Ok(c) => c,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        };
                        let mut phrases = request.engine.run(&chunk.samples, &request.dir, &cancel,
                            |partial| preview.post(partial.to_owned()))?;
                        preview.post(String::new());
                        queued.fetch_sub(1, Ordering::Relaxed);
                        if cancel.load(Ordering::Relaxed) { break; }
                        for p in &mut phrases {
                            p.start += request.start_ms + chunk.offset;
                            p.end += request.start_ms + chunk.offset;
                        }
                        remaining = remaining.saturating_sub(phrases.len());
                        post(Update::Phrases(phrases))?;
                        ensure!(remaining > 0, "History is full. Export and clear it before starting again.");
                    }
                    Ok(())
                })();
                stop.store(true, Ordering::Relaxed);
                let recorded = capture.join().map_err(|_| anyhow!("Audio worker interrupted"))?;
                if !cancel.load(Ordering::Relaxed) {
                    decoded.context("Recognition stopped")?;
                    recorded.context("Check the selected device, then refresh devices and retry")?;
                }
                Ok(())
            }));
            let _ = post(Update::Finished(result));
        })?;
        Ok(session)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.stop();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}
