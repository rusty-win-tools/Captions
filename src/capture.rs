use crate::{
    audio::{Converter, RATE},
    sapi,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::*,
        System::Com::{
            CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, STGM_READ,
            StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
        },
    },
    core::{GUID, HSTRING},
};

#[derive(Clone)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub output: bool,
    pub default: bool,
}

impl Source {
    pub fn label(&self) -> String {
        if self.default {
            format!("{}  ·  Default", self.name)
        } else {
            self.name.clone()
        }
    }
}

fn device_name(device: &IMMDevice) -> Result<String> {
    const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let mut name = store.GetValue(&FRIENDLY_NAME)?;
        let text = PropVariantToStringAlloc(&name);
        let _ = PropVariantClear(&mut name);
        sapi::owned_text(text?)
    }
}

pub fn sources() -> Result<Vec<Source>> {
    sapi::apartment(|| unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let mut result = Vec::new();
        for (flow, output) in [(eCapture, false), (eRender, true)] {
            let default = devices
                .GetDefaultAudioEndpoint(flow, eConsole)
                .ok()
                .and_then(|d| sapi::owned_text(d.GetId().ok()?).ok());
            let endpoints = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..endpoints.GetCount()? {
                let device = endpoints.Item(i)?;
                let id = sapi::owned_text(device.GetId()?)?;
                let name =
                    device_name(&device).unwrap_or_else(|_| format!("Device {} · {id}", i + 1));
                result.push(Source {
                    default: Some(&id) == default.as_ref(),
                    id,
                    name,
                    output,
                });
            }
        }
        result.sort_by_key(|d| (d.output, !d.default, d.name.to_lowercase()));
        Ok(result)
    })
    .context("Windows could not list active audio devices")
}

pub struct Chunk {
    pub offset: u64,
    pub samples: Vec<i16>,
}

pub struct Meter {
    pub elapsed: u64,
    pub level: f32,
    pub speech: bool,
    pub gaps: u32,
}

#[derive(Clone, Copy)]
pub struct Tuning {
    pub threshold_db: i32,
    pub block_seconds: usize,
    pub pause_ms: usize,
}

const FRAME: usize = RATE / 50;
const PRE_ROLL: usize = 12 * FRAME;

struct Gate {
    tuning: Tuning,
    threshold: f64,
    cursor: u64,
    pending: Vec<i16>,
    lead: VecDeque<i16>,
    active: Vec<i16>,
    voiced: usize,
    quiet: usize,
}

impl Gate {
    fn new(tuning: Tuning) -> Self {
        Self {
            tuning,
            threshold: 32768. * 10f64.powf(tuning.threshold_db as f64 / 20.),
            cursor: 0,
            pending: Vec::with_capacity(FRAME),
            lead: VecDeque::with_capacity(PRE_ROLL),
            active: Vec::new(),
            voiced: 0,
            quiet: 0,
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(Chunk) -> Result<()>) -> Result<()> {
        let samples = std::mem::take(&mut self.active);
        if self.voiced >= 3 {
            emit(Chunk {
                offset: (self.cursor - samples.len() as u64) / 16,
                samples,
            })?;
        }
        self.voiced = 0;
        self.quiet = 0;
        Ok(())
    }

    fn feed(
        &mut self,
        mut input: &[i16],
        emit: &mut impl FnMut(Chunk) -> Result<()>,
    ) -> Result<()> {
        while !input.is_empty() {
            let take = (FRAME - self.pending.len()).min(input.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.pending.len() != FRAME {
                continue;
            }
            self.cursor += FRAME as u64;
            let rms = (self
                .pending
                .iter()
                .map(|&s| (s as f64).powi(2))
                .sum::<f64>()
                / FRAME as f64)
                .sqrt();
            let voiced = rms >= self.threshold;
            if voiced {
                self.voiced += 1;
                self.quiet = 0;
                self.active.extend(self.lead.drain(..));
            }
            if self.voiced != 0 {
                self.active.append(&mut self.pending);
                if !voiced {
                    self.quiet += 20;
                }
                if self.quiet >= self.tuning.pause_ms
                    || self.active.len() >= self.tuning.block_seconds * RATE
                {
                    self.flush(emit)?;
                }
            } else {
                if self.lead.len() == PRE_ROLL {
                    self.lead.drain(..FRAME);
                }
                self.lead.extend(self.pending.drain(..));
            }
        }
        Ok(())
    }

    // WASAPI loopback may produce no packets while an output is idle. Account
    // for the gap without retaining hours of zeros or losing the last phrase.
    fn gap(&mut self, elapsed: u64, emit: &mut impl FnMut(Chunk) -> Result<()>) -> Result<()> {
        let target = elapsed * 16;
        if target > self.cursor + 16 * 100 {
            while self.cursor + FRAME as u64 <= target
                && (self.voiced != 0 || !self.pending.is_empty())
            {
                let missing = FRAME - self.pending.len();
                self.feed(&[0; FRAME][..missing], emit)?;
            }
            if self.voiced == 0 {
                self.lead.clear();
                self.cursor = target;
            }
        }
        Ok(())
    }

    fn finish(mut self, emit: &mut impl FnMut(Chunk) -> Result<()>) -> Result<()> {
        if !self.pending.is_empty() {
            let len = FRAME - self.pending.len();
            self.feed(&[0; FRAME][..len], emit)?;
        }
        self.flush(emit)
    }
}

struct Mix(*mut WAVEFORMATEX);

#[cfg(test)]
pub fn synthetic_packets(pcm: &[i16]) -> Result<Vec<Chunk>> {
    let mut converter = Converter::new(48_000, 2, 32, true, 8)?;
    let mut gate = Gate::new(Tuning {
        threshold_db: -46,
        block_seconds: 5,
        pause_ms: 460,
    });
    let mut chunks = Vec::new();
    let mut emit = |c| {
        chunks.push(c);
        Ok(())
    };
    for packet in pcm.chunks(160) {
        let stereo: Vec<_> = packet
            .iter()
            .flat_map(|&s| (s as f32 / 32768.).to_le_bytes().repeat(6))
            .collect();
        let mut samples = Vec::new();
        converter.convert(&stereo, &mut samples)?;
        gate.feed(&samples, &mut emit)?;
    }
    gate.finish(&mut emit)?;
    Ok(chunks)
}

impl Drop for Mix {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

impl Mix {
    fn converter(&self) -> Result<(Converter, usize)> {
        ensure!(!self.0.is_null(), "Missing device format");
        let format = unsafe { *self.0 };
        let tag = match format.wFormatTag {
            0xfffe if format.cbSize >= 22 => {
                let sub = unsafe { (*self.0.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat };
                match sub.to_u128() {
                    0x00000001_0000_0010_8000_00aa00389b71 => 1,
                    0x00000003_0000_0010_8000_00aa00389b71 => 3,
                    _ => bail!("Unsupported device encoding. Choose a PCM device."),
                }
            }
            n => n,
        };
        ensure!(
            matches!(tag, 1 | 3),
            "Choose a Windows PCM or floating-point audio device"
        );
        let align = format.nBlockAlign;
        let converter = Converter::new(
            format.nSamplesPerSec,
            format.nChannels as u32,
            format.wBitsPerSample as u32,
            tag == 3,
            align as u32,
        )?;
        Ok((converter, align as usize))
    }
}

struct Recording(IAudioClient);

impl Drop for Recording {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}

pub fn listen(
    source: &Source,
    tuning: Tuning,
    stop: &AtomicBool,
    mut meter: impl FnMut(Meter),
    mut emit: impl FnMut(Chunk) -> Result<()>,
) -> Result<()> {
    sapi::apartment(|| unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let device = devices
            .GetDevice(&HSTRING::from(&source.id))
            .context("This audio device is no longer available. Refresh devices.")?;
        let endpoint: IMMEndpoint = windows::core::Interface::cast(&device)?;
        let flow = endpoint.GetDataFlow()?;
        ensure!(
            flow == if source.output { eRender } else { eCapture },
            "The selected audio device has changed"
        );
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context(
            "Cannot access this device. Check Windows microphone privacy and device access.",
        )?;
        let mix = Mix(client.GetMixFormat()?);
        let (mut converter, align) = mix.converter()?;
        let flags = if source.output {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, mix.0, None)
            .context("Cannot start shared audio. Close exclusive-mode audio applications or try a different device.")?;
        let input: IAudioCaptureClient = client.GetService()?;
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        client
            .Start()
            .context("Audio input could not start. Check device access and permissions.")?;
        let recording = Recording(client);
        let began = Instant::now();
        let mut last_meter = began;
        let mut peak = 0f32;
        let mut gate = Gate::new(tuning);
        let mut samples = Vec::new();
        let mut silent = Vec::new();
        let mut gaps = 0;
        let mut first_packet = true;
        meter(Meter {
            elapsed: 0,
            level: 0.,
            speech: false,
            gaps,
        });
        while !stop.load(Ordering::Relaxed) {
            let now = began.elapsed().as_millis() as u64;
            ensure!(
                now < 12 * 3_600_000,
                "12-hour session limit reached. Export history and start another session."
            );
            if input.GetNextPacketSize()? == 0 {
                gate.gap(now, &mut emit)?;
                thread::sleep(Duration::from_millis(6));
            } else {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                input.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if !first_packet && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                    gaps += 1;
                }
                first_packet = false;
                let bytes = frames as usize * align;
                samples.clear();
                let converted = if bytes == 0 {
                    Ok(())
                } else if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    silent.resize(bytes, 0);
                    converter.convert(&silent, &mut samples)
                } else if data.is_null() {
                    Err(anyhow::anyhow!(
                        "Windows returned an unreadable audio packet"
                    ))
                } else {
                    converter.convert(std::slice::from_raw_parts(data, bytes), &mut samples)
                };
                input.ReleaseBuffer(frames)?;
                converted?;
                let top = samples.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0);
                peak = peak.max(top as f32 / 32768.);
                gate.gap(now.saturating_sub(samples.len() as u64 / 16), &mut emit)?;
                gate.feed(&samples, &mut emit)?;
            }
            if last_meter.elapsed() >= Duration::from_millis(75) {
                meter(Meter {
                    elapsed: now,
                    level: peak,
                    speech: gate.voiced != 0,
                    gaps,
                });
                peak = 0.;
                last_meter = Instant::now();
            }
        }
        drop(recording);
        gate.finish(&mut emit)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate() -> Gate {
        Gate::new(Tuning {
            threshold_db: -40,
            block_seconds: 3,
            pause_ms: 400,
        })
    }

    #[test]
    fn silent_output_gap_flushes_audio_and_preserves_the_next_timestamp() -> Result<()> {
        let mut gate = gate();
        let mut chunks = Vec::new();
        let mut emit = |c| {
            chunks.push(c);
            Ok(())
        };
        gate.feed(&[0; RATE], &mut emit)?;
        gate.feed(&[1000; RATE], &mut emit)?;
        gate.gap(58_000, &mut emit)?;
        gate.feed(&[2000; RATE / 2], &mut emit)?;
        gate.finish(&mut emit)?;
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].offset, 760);
        assert_eq!(chunks[0].samples.len(), PRE_ROLL + RATE + 6400);
        assert_eq!(chunks[1].offset, 58_000);
        Ok(())
    }

    #[test]
    fn quiet_input_is_not_transcribed_and_continuous_speech_is_bounded() -> Result<()> {
        let mut gate = gate();
        let mut lengths = Vec::new();
        let mut emit = |c: Chunk| {
            lengths.push(c.samples.len());
            Ok(())
        };
        gate.feed(&[2; RATE], &mut emit)?;
        for _ in 0..7 {
            gate.feed(&[1200; RATE], &mut emit)?;
        }
        gate.finish(&mut emit)?;
        assert_eq!(lengths, [RATE * 3, RATE * 3, RATE + PRE_ROLL]);
        Ok(())
    }
}
