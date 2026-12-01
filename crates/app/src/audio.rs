//! Audio output: a shared sample queue drained by the cpal callback, with an
//! adaptive resampler that keeps latency stable without audible crackles.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};

const IN_RATE: f64 = 44100.0;
/// Target queue fill (stereo frames), about 70 ms.
const TARGET_FILL: f64 = 3072.0;
const MAX_FILL: usize = 8192;

struct Shared {
    queue: VecDeque<(f32, f32)>,
    volume: f32,
}

pub struct Audio {
    shared: Arc<Mutex<Shared>>,
    _stream: Option<cpal::Stream>,
}

struct Resampler {
    pos: f64,
    prev: (f32, f32),
    cur: (f32, f32),
}

impl Resampler {
    fn next(&mut self, s: &mut Shared, step: f64) -> (f32, f32) {
        self.pos += step;
        while self.pos >= 1.0 {
            self.pos -= 1.0;
            self.prev = self.cur;
            if let Some(v) = s.queue.pop_front() {
                self.cur = v;
            } else {
                // Underrun: fade towards silence.
                self.cur = (self.cur.0 * 0.95, self.cur.1 * 0.95);
            }
        }
        let t = self.pos as f32;
        (self.prev.0 + (self.cur.0 - self.prev.0) * t, self.prev.1 + (self.cur.1 - self.prev.1) * t)
    }
}

fn build<T: SizedSample + FromSample<f32> + 'static>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: Arc<Mutex<Shared>>,
) -> Option<cpal::Stream> {
    let channels = config.channels as usize;
    let base_step = IN_RATE / config.sample_rate.0 as f64;
    let mut rs = Resampler { pos: 0.0, prev: (0.0, 0.0), cur: (0.0, 0.0) };
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut s = shared.lock().unwrap();
                let fill = s.queue.len() as f64;
                // Nudge the playback rate by at most 0.5% to track the producer.
                let adjust = ((fill - TARGET_FILL) / TARGET_FILL).clamp(-1.0, 1.0) * 0.005;
                let step = base_step * (1.0 + adjust);
                let vol = s.volume;
                for frame in data.chunks_mut(channels) {
                    let (l, r) = rs.next(&mut s, step);
                    for (i, out) in frame.iter_mut().enumerate() {
                        let v = if i % 2 == 0 { l } else { r };
                        *out = T::from_sample((v * vol).clamp(-1.0, 1.0));
                    }
                }
            },
            |e| eprintln!("audio: {e}"),
            None,
        )
        .ok()
}

impl Audio {
    pub fn new(volume: u32) -> Audio {
        let shared = Arc::new(Mutex::new(Shared { queue: VecDeque::with_capacity(MAX_FILL), volume: volume as f32 / 100.0 }));
        let stream = Self::open(shared.clone());
        if stream.is_none() {
            eprintln!("audio: no output device, running muted");
        }
        Audio { shared, _stream: stream }
    }

    fn open(shared: Arc<Mutex<Shared>>) -> Option<cpal::Stream> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let mut config: cpal::StreamConfig = supported.config();
        // Prefer 44.1 kHz when the device supports it (no resampling).
        if let Ok(mut ranges) = device.supported_output_configs() {
            if ranges.any(|r| {
                r.channels() == config.channels
                    && r.sample_format() == supported.sample_format()
                    && r.min_sample_rate().0 <= 44100
                    && r.max_sample_rate().0 >= 44100
            }) {
                config.sample_rate = cpal::SampleRate(44100);
            }
        }
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(&device, &config, shared),
            cpal::SampleFormat::I16 => build::<i16>(&device, &config, shared),
            cpal::SampleFormat::U16 => build::<u16>(&device, &config, shared),
            cpal::SampleFormat::I32 => build::<i32>(&device, &config, shared),
            _ => None,
        }?;
        stream.play().ok()?;
        Some(stream)
    }

    /// Queue interleaved stereo i16 samples at 44.1 kHz.
    pub fn push(&self, samples: &[i16]) {
        let mut s = self.shared.lock().unwrap();
        for f in samples.chunks_exact(2) {
            s.queue.push_back((f[0] as f32 / 32768.0, f[1] as f32 / 32768.0));
        }
        let len = s.queue.len();
        if len > MAX_FILL {
            s.queue.drain(..len - TARGET_FILL as usize);
        }
    }

    pub fn set_volume(&self, volume: u32) {
        self.shared.lock().unwrap().volume = volume.min(100) as f32 / 100.0;
    }

    pub fn clear(&self) {
        self.shared.lock().unwrap().queue.clear();
    }
}
