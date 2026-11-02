use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_AUTOMATION_EVENTS: usize = 512;
const MAX_SHARED_AUDIO_QUEUE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Automation {
    Step,
    Linear,
    Exponential,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AutomationEvent {
    kind: Automation,
    time: f64,
    value: f64,
    integral: f64,
}

impl AutomationEvent {
    fn area(self, end: Self, time: f64) -> f64 {
        let dt = time - self.time;
        if dt == 0. {
            return 0.;
        }
        let mean = match end.kind {
            Automation::Linear => {
                self.value + (end.value - self.value) * 0.5 * (dt / (end.time - self.time))
            }
            Automation::Exponential if self.value * end.value > 0. && self.value != end.value => {
                let x = (end.value / self.value).ln() * (dt / (end.time - self.time));
                if x == 0. {
                    self.value
                } else {
                    self.value * x.exp_m1() / x
                }
            }
            _ => self.value,
        };
        dt * mean
    }
}
#[derive(Clone, Debug)]
pub struct AudioValue {
    min: f64,
    pub(crate) max: f64,
    events: Vec<AutomationEvent>,
}

impl AudioValue {
    pub fn new(initial: f64, min: f64, max: f64) -> Self {
        let clamped = initial.clamp(min, max);
        Self {
            min,
            max,
            events: vec![AutomationEvent {
                kind: Automation::Step,
                time: 0.0,
                value: clamped,
                integral: 0.0,
            }],
        }
    }

    pub fn set(&mut self, value: f64, time: f64) -> Result<(), String> {
        if !value.is_finite() {
            return Err("Invalid audio parameter".into());
        }
        self.schedule(value.clamp(self.min, self.max), time, Automation::Step)
    }

    pub fn schedule(&mut self, value: f64, time: f64, kind: Automation) -> Result<(), String> {
        if !value.is_finite()
            || !time.is_finite()
            || time < 0.0
            || (kind == Automation::Exponential && value == 0.)
        {
            return Err("Invalid AudioValue parameter or time".into());
        }
        let i = self.events.partition_point(|e| e.time <= time);
        let event = AutomationEvent {
            time,
            value,
            kind,
            integral: 0.,
        };
        let pos = if i > 0
            && kind == Automation::Step
            && self.events[i - 1].time == time
            && self.events[i - 1].kind == kind
        {
            self.events[i - 1] = event;
            i - 1
        } else {
            if self.events.len() >= MAX_AUTOMATION_EVENTS {
                return Err("Audio automation event limit exceeded".into());
            }
            self.events.insert(i, event);
            i
        };
        for k in pos.max(1)..self.events.len() {
            let prev = self.events[k - 1];
            let end = self.events[k];
            self.events[k].integral = prev.integral + prev.area(end, end.time);
        }
        Ok(())
    }

    pub fn at(&self, time: f64) -> f64 {
        if self.events.len() == 1 {
            return self.events[0].value;
        }
        let i = self.find_event(time);
        let prev = self.events[i];
        match self.events.get(i + 1) {
            Some(next) if next.kind != Automation::Step && time > prev.time => {
                let t = (time - prev.time) / (next.time - prev.time);
                match next.kind {
                    Automation::Linear => prev.value + (next.value - prev.value) * t,
                    Automation::Exponential if prev.value * next.value > 0. => {
                        prev.value * (next.value / prev.value).powf(t)
                    }
                    _ => prev.value,
                }
            }
            _ => prev.value,
        }
    }

    pub(crate) fn modulated_at(&self, time: f64, input: f32, default: f32) -> f32 {
        let value = self.at(time) as f32 + input;
        if value.is_nan() {
            default
        } else {
            value.clamp(self.min as f32, self.max as f32)
        }
    }

    pub fn integral(&self, time: f64) -> f64 {
        let i = self.find_event(time);
        let ev = self.events[i];
        ev.integral
            + self
                .events
                .get(i + 1)
                .map_or_else(|| (time - ev.time) * ev.value, |next| ev.area(*next, time))
    }

    pub fn release(&mut self, time: f64) {
        let val = self.at(time);
        let integ = self.integral(time);
        self.events = vec![AutomationEvent {
            kind: Automation::Step,
            time,
            value: val,
            integral: integ,
        }];
    }

    fn find_event(&self, time: f64) -> usize {
        let mut low = 0usize;
        let mut high = self.events.len();
        while low + 1 < high {
            let mid = (low + high) / 2;
            if self.events[mid].time <= time {
                low = mid;
            } else {
                high = mid;
            }
        }
        low
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioSourceHubLimits {
    pub channels: usize,
    pub max_packet_frames: usize,
    pub max_source_frames: usize,
    pub max_readers: usize,
    pub max_created_readers: usize,
    pub max_queued_frames: usize,
}

impl AudioSourceHubLimits {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.channels, 1 | 2)
            || self.max_packet_frames == 0
            || self.max_source_frames == 0
            || self.max_readers == 0
            || self.max_created_readers == 0
            || self.max_queued_frames == 0
        {
            return Err("Invalid shared audio bounds".to_owned());
        }
        if self.max_packet_frames > self.max_queued_frames
            || self.max_readers > self.max_created_readers
        {
            return Err("Invalid shared audio format or queue bounds".to_owned());
        }
        if self.max_readers > 64
            || self.max_created_readers > 4096
            || self
                .max_queued_frames
                .saturating_mul(self.channels)
                .saturating_mul(4)
                .saturating_mul(self.max_readers)
                > MAX_SHARED_AUDIO_QUEUE_BYTES
        {
            return Err("Shared audio queues must not exceed 16 MiB".to_owned());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioPacket {
    pub frames: usize,
    pub channels: usize,
    pub samples: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioHubMetrics {
    pub holds: usize,
    pub readers: usize,
    pub created_readers: usize,
    pub queued_frames: usize,
    pub retained_bytes: usize,
    pub source_frames: usize,
    pub source_closed: bool,
    pub state: String,
    pub cleanup_verified: bool,
}

struct ReaderState {
    queue: VecDeque<AudioPacket>,
    queued_frames: usize,
    failed_reason: Option<String>,
}

pub struct AudioSourceHub {
    limits: AudioSourceHubLimits,
    readers: BTreeMap<u64, ReaderState>,
    holds: BTreeSet<u64>,
    next_id: u64,
    created_readers: usize,
    created_holds: usize,
    source_frames: usize,
    halted: bool,
    terminal: bool,
    source_closed: bool,
}

impl AudioSourceHub {
    pub fn new(limits: AudioSourceHubLimits) -> Result<Self, String> {
        limits.validate()?;
        Ok(Self {
            limits,
            readers: BTreeMap::new(),
            holds: BTreeSet::new(),
            next_id: 1,
            created_readers: 0,
            created_holds: 0,
            source_frames: 0,
            halted: false,
            terminal: false,
            source_closed: false,
        })
    }

    pub fn open_reader(&mut self) -> Result<u64, String> {
        if self.halted {
            return Err("Shared audio source has ended".to_owned());
        }
        if self.readers.len() >= self.limits.max_readers
            || self.created_readers >= self.limits.max_created_readers
        {
            return Err("Shared audio reader limit exceeded".to_owned());
        }
        let id = self.next_id;
        self.next_id += 1;
        self.created_readers += 1;
        self.readers.insert(
            id,
            ReaderState {
                queue: VecDeque::new(),
                queued_frames: 0,
                failed_reason: None,
            },
        );
        Ok(id)
    }

    pub fn retain(&mut self) -> Result<u64, String> {
        if self.halted {
            return Err("Shared audio source has ended".to_owned());
        }
        if self.holds.len() >= self.limits.max_readers
            || self.created_holds >= self.limits.max_created_readers
        {
            return Err("Shared audio owner limit exceeded".to_owned());
        }
        let id = self.next_id;
        self.next_id += 1;
        self.created_holds += 1;
        self.holds.insert(id);
        Ok(id)
    }

    pub fn release_hold(&mut self, hold_id: u64) {
        self.holds.remove(&hold_id);
        self.close_if_unused();
    }

    pub fn close_reader(&mut self, reader_id: u64) {
        self.readers.remove(&reader_id);
        self.close_if_unused();
    }

    pub fn push_packet(&mut self, frames: usize, samples: Vec<f32>) -> Result<(), String> {
        if self.halted {
            return Err("Shared audio source has ended".to_owned());
        }
        if frames == 0
            || frames > self.limits.max_packet_frames
            || samples.len() != frames * self.limits.channels
        {
            return Err("Invalid audio packet dimensions".to_owned());
        }
        if self.source_frames + frames > self.limits.max_source_frames {
            self.close();
            return Err("Shared audio source frame limit exceeded".to_owned());
        }
        self.source_frames += frames;

        let packet = AudioPacket {
            frames,
            channels: self.limits.channels,
            samples,
        };

        for reader in self.readers.values_mut() {
            if reader.failed_reason.is_some() {
                continue;
            }
            if reader.queued_frames + frames > self.limits.max_queued_frames {
                reader.queue.clear();
                reader.queued_frames = 0;
                reader.failed_reason = Some("Shared audio reader queue limit exceeded".to_owned());
            } else {
                reader.queued_frames += frames;
                reader.queue.push_back(packet.clone());
            }
        }
        Ok(())
    }

    pub fn read_reader(&mut self, reader_id: u64) -> Result<Option<AudioPacket>, String> {
        let Some(reader) = self.readers.get_mut(&reader_id) else {
            return Ok(None);
        };
        if let Some(ref err) = reader.failed_reason {
            let msg = err.clone();
            self.readers.remove(&reader_id);
            self.close_if_unused();
            return Err(msg);
        }
        if let Some(pkt) = reader.queue.pop_front() {
            reader.queued_frames = reader.queued_frames.saturating_sub(pkt.frames);
            Ok(Some(pkt))
        } else {
            Ok(None)
        }
    }

    pub fn close(&mut self) {
        self.halted = true;
        self.terminal = true;
        self.source_closed = true;
        self.readers.clear();
        self.holds.clear();
    }

    fn close_if_unused(&mut self) {
        if self.readers.is_empty() && self.holds.is_empty() {
            self.close();
        }
    }

    pub fn metrics(&self) -> AudioHubMetrics {
        let queued_frames: usize = self.readers.values().map(|r| r.queued_frames).sum();
        let retained_bytes = queued_frames * self.limits.channels * 4;
        let state = if self.terminal {
            "closed"
        } else if self.halted {
            "closing"
        } else {
            "open"
        }
        .to_owned();
        let cleanup_verified = self.terminal && self.source_closed && queued_frames == 0;
        AudioHubMetrics {
            holds: self.holds.len(),
            readers: self.readers.len(),
            created_readers: self.created_readers,
            queued_frames,
            retained_bytes,
            source_frames: self.source_frames,
            source_closed: self.source_closed,
            state,
            cleanup_verified,
        }
    }
}

pub const AUDIO_QUANTUM_FRAMES: usize = 128;
const MAX_AUDIO_GRAPH_NODES: usize = 1024;
const MAX_AUDIO_GRAPH_EDGES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AudioNodeId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioNodeKind {
    Constant,
    Oscillator,
    Gain,
    StereoPanner,
    WaveShaper,
    IirFilter,
    BiquadFilter,
    Delay,
    Buffer,
    Destination,
    ChannelMerger,
    ChannelSplitter,
    Convolver,
}

// Comparing in seconds preserves times supplied as frame / rate even when
// converting them back to frames would round slightly above the integer.
fn first_frame(time: f64, rate: f64) -> f64 {
    let frame = (time * rate).floor();
    if frame / rate < time {
        frame + 1.0
    } else {
        frame
    }
}

// A constant k-rate interval. Coordinates are in context and buffer frames
// respectively, so random-access quantum rendering does not accumulate drift.
#[derive(Clone, Debug)]
struct PlaybackSegment {
    frame: f64,
    position: f64,
    step: f64,
}
impl PlaybackSegment {
    fn position_at(&self, frame: f64, region: Option<(f64, f64)>) -> f64 {
        let pos = self.position + (frame - self.frame) * self.step;
        if let Some((lo, hi)) = region
            && ((self.step > 0.0 && pos >= hi) || (self.step < 0.0 && pos < lo))
        {
            return lo + (pos - lo).rem_euclid(hi - lo);
        }
        pos
    }
}

#[derive(Clone, Debug)]
struct GraphNode {
    kind: AudioNodeKind,
    inputs: BTreeSet<(AudioNodeId, usize, usize)>,
    parameter: Option<AudioValue>,
    pitch: Option<Box<[AudioValue; 2]>>,
    oversample: u8,
    wave: Option<Box<crate::periodic_wave::PeriodicWave>>,
    started: Option<f64>,
    stopped: f64,
    playback: Vec<PlaybackSegment>,
    loop_region: Option<(f64, f64)>,
    natural_end: Option<f64>,
    buffer_channels: Vec<Vec<f32>>,
    input_channels: Option<u8>,
    max_channels: u8,
    discrete: bool,
    buffer_sample_rate: u32,
}

impl GraphNode {
    fn delay_blocks(&self, rate: f64) -> usize {
        let time = self.parameter.as_ref().unwrap();
        let maximum = if self.inputs.iter().any(|edge| edge.1 == 1) {
            time.max
        } else {
            time.events.iter().map(|e| e.value).fold(0., f64::max)
        };
        (f64::from(maximum as f32 * rate as f32)
            .min(time.max * rate)
            .ceil() as usize)
            .div_ceil(AUDIO_QUANTUM_FRAMES)
    }
}

#[derive(Default)]
struct RenderHistory {
    filters: BTreeMap<AudioNodeId, Box<crate::convolution::Convolution>>,
    oscillator_phase: BTreeMap<AudioNodeId, f64>,
    waves: BTreeMap<AudioNodeId, (usize, Vec<f64>)>,
    biquad: BTreeMap<AudioNodeId, Vec<[f64; 4]>>,
    iir: BTreeMap<AudioNodeId, Vec<Vec<f64>>>,
    shapers: BTreeMap<AudioNodeId, crate::waveshaper::Oversampler>,
    delays: BTreeMap<AudioNodeId, crate::delay::DelayLine>,
}

pub struct NativeAudioGraph {
    pub sample_rate: u32,
    nodes: BTreeMap<AudioNodeId, GraphNode>,
    biquads: BTreeMap<AudioNodeId, crate::biquad::Biquad>,
    iir_taps: BTreeMap<AudioNodeId, Vec<(f64, f64)>>,
    next_id: u64,
    node_limit: usize,
    edges: usize,
    closed: bool,
}

fn compound_rate(rate: &AudioValue, detune: &AudioValue, time: f64) -> f64 {
    let r = f64::from(rate.at(time) as f32);
    let d = f64::from(detune.at(time) as f32);
    if r == 0. {
        0.
    } else if d == 0. {
        r
    } else {
        (r * 2.0_f64.powf(d / 1200.)).clamp(f32::MIN.into(), f32::MAX.into())
    }
}

impl NativeAudioGraph {
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        Self::with_node_limit(sample_rate, MAX_AUDIO_GRAPH_NODES)
    }

    pub fn with_node_limit(sample_rate: u32, node_limit: usize) -> Result<Self, String> {
        if !(3_000..=384_000).contains(&sample_rate) {
            return Err("Invalid audio sample rate".to_owned());
        }
        Ok(Self {
            sample_rate,
            nodes: BTreeMap::new(),
            iir_taps: BTreeMap::new(),
            biquads: BTreeMap::new(),
            next_id: 1,
            node_limit,
            edges: 0,
            closed: false,
        })
    }

    fn alloc_node(
        &mut self,
        kind: AudioNodeKind,
        param: Option<AudioValue>,
    ) -> Result<AudioNodeId, String> {
        if self.closed {
            return Err("Audio context is closed".to_owned());
        }
        if self.nodes.len() >= self.node_limit {
            return Err("Audio node limit exceeded".to_owned());
        }
        let id = AudioNodeId(self.next_id);
        self.next_id += 1;
        self.nodes.insert(
            id,
            GraphNode {
                kind,
                inputs: BTreeSet::new(),
                parameter: param,
                pitch: None,
                wave: None,
                oversample: 1,
                started: None,
                stopped: f64::INFINITY,
                playback: Vec::new(),
                loop_region: None,
                natural_end: None,
                buffer_channels: Vec::new(),
                input_channels: None,
                max_channels: 32,
                discrete: false,
                buffer_sample_rate: self.sample_rate,
            },
        );
        Ok(id)
    }

    pub fn create_constant_source(&mut self, offset: f32) -> Result<AudioNodeId, String> {
        self.alloc_node(
            AudioNodeKind::Constant,
            Some(AudioValue::new(
                offset.into(),
                f32::MIN.into(),
                f32::MAX.into(),
            )),
        )
    }

    pub fn create_oscillator(&mut self) -> Result<AudioNodeId, String> {
        let half = f64::from(self.sample_rate) / 2.0;
        self.alloc_node(
            AudioNodeKind::Oscillator,
            Some(AudioValue::new(440.0, -half, half)),
        )
    }

    pub fn set_oscillator_pitch(
        &mut self,
        id: AudioNodeId,
        pitch: [AudioValue; 2],
    ) -> Result<(), String> {
        if self.nodes.get(&id).map(|n| n.kind) != Some(AudioNodeKind::Oscillator) {
            return Err("Expected oscillator".into());
        }
        self.nodes.get_mut(&id).unwrap().pitch = Some(Box::new(pitch));
        Ok(())
    }

    pub fn create_periodic_oscillator(
        &mut self,
        real: Vec<f32>,
        imag: Vec<f32>,
        normalize: bool,
    ) -> Result<AudioNodeId, String> {
        let wave = crate::periodic_wave::PeriodicWave::new(real, imag, normalize)?;
        let id = self.create_oscillator()?;
        self.nodes.get_mut(&id).unwrap().wave = Some(Box::new(wave));
        Ok(id)
    }

    pub fn create_gain(&mut self) -> Result<AudioNodeId, String> {
        self.alloc_node(
            AudioNodeKind::Gain,
            Some(AudioValue::new(1., f32::MIN.into(), f32::MAX.into())),
        )
    }

    pub fn create_biquad_filter(&mut self, kind: crate::BiquadType) -> Result<AudioNodeId, String> {
        let id = self.alloc_node(AudioNodeKind::BiquadFilter, None)?;
        self.biquads.insert(id, crate::biquad::Biquad::new(kind));
        Ok(id)
    }

    pub fn biquad_parameter(
        &mut self,
        id: AudioNodeId,
        index: usize,
    ) -> Result<&mut AudioValue, String> {
        self.biquads
            .get_mut(&id)
            .and_then(|b| b.params.get_mut(index))
            .ok_or_else(|| "Invalid biquad parameter".into())
    }

    pub fn connect_biquad_parameter(
        &mut self,
        from: AudioNodeId,
        output: usize,
        to: AudioNodeId,
        index: usize,
    ) -> Result<(), String> {
        if !self.biquads.contains_key(&to) || index >= 4 {
            return Err("Invalid biquad parameter".into());
        }
        self.connect_edge(from, to, 1 + index, output)
    }

    pub fn create_iir_filter(&mut self, b: &[f64], a: &[f64]) -> Result<AudioNodeId, String> {
        if !(1..=20).contains(&b.len())
            || !(1..=20).contains(&a.len())
            || a[0] == 0.
            || b.iter().all(|v| *v == 0.)
            || !a.iter().chain(b).all(|v| v.is_finite())
        {
            return Err("Invalid IIR filter coefficients".into());
        }
        let id = self.alloc_node(AudioNodeKind::IirFilter, None)?;
        let taps = (0..a.len().max(b.len()))
            .map(|k| {
                (
                    b.get(k).copied().unwrap_or(0.) / a[0],
                    a.get(k).copied().unwrap_or(0.) / a[0],
                )
            })
            .collect();
        self.iir_taps.insert(id, taps);
        Ok(id)
    }

    pub fn create_wave_shaper(
        &mut self,
        curve: Option<Vec<f32>>,
        factor: u8,
    ) -> Result<AudioNodeId, String> {
        if !matches!(factor, 1 | 2 | 4) || curve.as_ref().is_some_and(|c| c.len() < 2) {
            return Err("Invalid wave shaping curve or oversampling factor".into());
        }
        let id = self.alloc_node(AudioNodeKind::WaveShaper, None)?;
        let node = self.nodes.get_mut(&id).unwrap();
        node.oversample = factor;
        node.buffer_channels.extend(curve);
        Ok(id)
    }

    pub fn create_delay(&mut self, maximum: f64) -> Result<AudioNodeId, String> {
        if !(maximum > 0. && maximum < 180.) {
            return Err("Invalid maximum delay".into());
        }
        let id = self.alloc_node(AudioNodeKind::Delay, Some(AudioValue::new(0., 0., maximum)))?;
        Ok(id)
    }

    pub fn delay_history_bytes(&self, id: AudioNodeId, frames: usize) -> Option<usize> {
        let node = self.nodes.get(&id)?;
        if node.kind != AudioNodeKind::Delay {
            return None;
        }
        let blocks = node
            .delay_blocks(self.sample_rate.into())
            .min(frames.div_ceil(AUDIO_QUANTUM_FRAMES));
        let width = usize::from(node.input_channels.unwrap_or(node.max_channels));
        // The current mixed block is charged separately by the offline renderer.
        blocks.checked_mul(
            width * (AUDIO_QUANTUM_FRAMES * size_of::<f32>() + size_of::<Vec<f32>>())
                + 2 * size_of::<Vec<Vec<f32>>>(),
        )
    }

    pub fn create_stereo_panner(&mut self) -> Result<AudioNodeId, String> {
        let id = self.alloc_node(
            AudioNodeKind::StereoPanner,
            Some(AudioValue::new(0., f32::MIN.into(), f32::MAX.into())),
        )?;
        self.nodes.get_mut(&id).unwrap().max_channels = 2;
        Ok(id)
    }

    pub fn set_input_channels(
        &mut self,
        id: AudioNodeId,
        channels: Option<u8>,
        discrete: bool,
    ) -> Result<(), String> {
        let node = self.nodes.get_mut(&id).ok_or("Audio node not found")?;
        if !matches!(
            node.kind,
            AudioNodeKind::WaveShaper
                | AudioNodeKind::Delay
                | AudioNodeKind::IirFilter
                | AudioNodeKind::BiquadFilter
                | AudioNodeKind::Gain
                | AudioNodeKind::StereoPanner
                | AudioNodeKind::Convolver
                | AudioNodeKind::Destination
        ) || channels.is_some_and(|n| {
            !(1..=32).contains(&n)
                || (matches!(
                    node.kind,
                    AudioNodeKind::Convolver | AudioNodeKind::StereoPanner
                ) && n > 2)
        }) {
            return Err("Unsupported input channel configuration".into());
        }
        node.input_channels = channels;
        node.discrete = discrete;
        Ok(())
    }

    pub fn create_buffer_source(&mut self) -> Result<AudioNodeId, String> {
        self.alloc_node(AudioNodeKind::Buffer, None)
    }

    pub fn create_convolver(
        &mut self,
        mut impulse: Vec<Vec<f32>>,
        normalize: bool,
        mono_input: bool,
    ) -> Result<AudioNodeId, String> {
        let len = impulse.first().map_or(0, Vec::len);
        if !matches!(impulse.len(), 0 | 1 | 2 | 4)
            || impulse.iter().any(|ch| ch.is_empty() || ch.len() != len)
        {
            return Err("Invalid convolution impulse response".into());
        }
        if normalize && len > 0 {
            let energy: f64 = impulse
                .iter()
                .flatten()
                .map(|&x| f64::from(x).powi(2))
                .sum();
            let rms = (energy / (len * impulse.len()) as f64).sqrt();
            let power = if rms.is_finite() {
                rms.max(0.000125)
            } else {
                0.000125
            };
            let mut scale = 0.00125 * 44100.0 / f64::from(self.sample_rate) / power;
            if impulse.len() == 4 {
                scale *= 0.5;
            }
            for x in impulse.iter_mut().flatten() {
                *x = (f64::from(*x) * scale) as f32;
            }
        }
        let id = self.alloc_node(AudioNodeKind::Convolver, None)?;
        let node = self.nodes.get_mut(&id).unwrap();
        node.buffer_channels = impulse;
        node.max_channels = 2;
        node.input_channels = mono_input.then_some(1);
        Ok(id)
    }

    pub fn limit_input_channels(&mut self, id: AudioNodeId, limit: u8) -> Result<(), String> {
        let node = self.nodes.get_mut(&id).ok_or("Audio node not found")?;
        if !(1..=32).contains(&limit)
            || !matches!(
                node.kind,
                AudioNodeKind::WaveShaper
                    | AudioNodeKind::Delay
                    | AudioNodeKind::IirFilter
                    | AudioNodeKind::BiquadFilter
                    | AudioNodeKind::Gain
                    | AudioNodeKind::StereoPanner
                    | AudioNodeKind::Convolver
            )
        {
            return Err("Invalid channel count limit".into());
        }
        node.max_channels = if matches!(
            node.kind,
            AudioNodeKind::Convolver | AudioNodeKind::StereoPanner
        ) {
            limit.min(2)
        } else {
            limit
        };
        Ok(())
    }

    pub fn create_channel_merger(&mut self) -> Result<AudioNodeId, String> {
        self.create_channel_router(AudioNodeKind::ChannelMerger, 2, false)
    }

    pub fn create_channel_router(
        &mut self,
        kind: AudioNodeKind,
        ports: u8,
        discrete: bool,
    ) -> Result<AudioNodeId, String> {
        if !matches!(
            kind,
            AudioNodeKind::ChannelMerger | AudioNodeKind::ChannelSplitter
        ) || !(1..=32).contains(&ports)
        {
            return Err("Invalid channel router".into());
        }
        let id = self.alloc_node(kind, None)?;
        let node = self.nodes.get_mut(&id).unwrap();
        node.input_channels = Some(ports);
        node.discrete = discrete || kind == AudioNodeKind::ChannelSplitter;
        Ok(id)
    }

    pub fn create_destination(&mut self) -> Result<AudioNodeId, String> {
        self.alloc_node(AudioNodeKind::Destination, None)
    }

    pub fn set_parameter_at_time(
        &mut self,
        node_id: AudioNodeId,
        value: f64,
        time: f64,
    ) -> Result<(), String> {
        self.parameter_mut(node_id)?.set(value, time)
    }

    pub fn parameter_mut(&mut self, id: AudioNodeId) -> Result<&mut AudioValue, String> {
        self.nodes
            .get_mut(&id)
            .and_then(|n| n.parameter.as_mut())
            .ok_or_else(|| "Audio node has no parameter".into())
    }

    pub fn set_buffer(
        &mut self,
        node_id: AudioNodeId,
        channels: Vec<Vec<f32>>,
        sample_rate: u32,
    ) -> Result<(), String> {
        if !(3_000..=384_000).contains(&sample_rate)
            || channels.is_empty()
            || channels.len() > 32
            || channels[0].is_empty()
            || channels
                .iter()
                .any(|channel| channel.len() != channels[0].len())
        {
            return Err("Invalid audio buffer".to_owned());
        }
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or_else(|| "Audio node not found".to_owned())?;
        if node.kind != AudioNodeKind::Buffer || node.started.is_some() {
            return Err("Cannot change a started audio source".to_owned());
        }
        node.buffer_channels = channels;
        node.buffer_sample_rate = sample_rate;
        Ok(())
    }

    pub fn connect(&mut self, from: AudioNodeId, to: AudioNodeId) -> Result<(), String> {
        self.connect_input(from, to, 0)
    }

    pub fn connect_input(
        &mut self,
        from: AudioNodeId,
        to: AudioNodeId,
        input: usize,
    ) -> Result<(), String> {
        self.connect_ports(from, 0, to, input)
    }

    pub fn connect_ports(
        &mut self,
        from: AudioNodeId,
        output: usize,
        to: AudioNodeId,
        input: usize,
    ) -> Result<(), String> {
        let to_kind = self
            .nodes
            .get(&to)
            .ok_or_else(|| "Destination node not found".to_owned())?
            .kind;
        if matches!(
            to_kind,
            AudioNodeKind::Oscillator | AudioNodeKind::Buffer | AudioNodeKind::Constant
        ) {
            return Err("Audio node has no matching input or output".to_owned());
        }
        if input
            >= if to_kind == AudioNodeKind::ChannelMerger {
                usize::from(self.nodes[&to].input_channels.unwrap())
            } else {
                1
            }
        {
            return Err("Invalid audio input".to_owned());
        }
        self.connect_edge(from, to, input, output)
    }

    pub fn connect_constant_offset(
        &mut self,
        from: AudioNodeId,
        to: AudioNodeId,
    ) -> Result<(), String> {
        if self.nodes.get(&to).map(|n| n.kind) != Some(AudioNodeKind::Constant) {
            return Err("Expected a constant offset destination".into());
        }
        self.connect_edge(from, to, 0, 0)
    }

    pub fn connect_gain_param(&mut self, from: AudioNodeId, to: AudioNodeId) -> Result<(), String> {
        if self.nodes.get(&to).map(|n| n.kind) != Some(AudioNodeKind::Gain) {
            return Err("Expected a gain parameter destination".into());
        }
        self.connect_edge(from, to, 1, 0)
    }

    pub fn connect_param_output(
        &mut self,
        from: AudioNodeId,
        output: usize,
        to: AudioNodeId,
    ) -> Result<(), String> {
        let port = match self.nodes.get(&to).map(|n| n.kind) {
            Some(AudioNodeKind::Delay | AudioNodeKind::Gain | AudioNodeKind::StereoPanner) => 1,
            Some(AudioNodeKind::Constant) => 0,
            _ => return Err("Expected an audio parameter destination".into()),
        };
        self.connect_edge(from, to, port, output)
    }

    fn connect_edge(
        &mut self,
        from: AudioNodeId,
        to: AudioNodeId,
        input: usize,
        output: usize,
    ) -> Result<(), String> {
        let source = self.nodes.get(&from).ok_or("Source node not found")?;
        if source.kind == AudioNodeKind::Destination
            || output
                >= if source.kind == AudioNodeKind::ChannelSplitter {
                    usize::from(source.input_channels.unwrap())
                } else {
                    1
                }
        {
            return Err("Audio node has no matching output".into());
        }
        if self.nodes[&to].inputs.contains(&(from, input, output)) {
            return Ok(());
        }
        if self.edges >= MAX_AUDIO_GRAPH_EDGES {
            return Err("Audio connection limit exceeded".to_owned());
        }
        if self.reaches(from, to) {
            return Err("Audio feedback cycles are unsupported".to_owned());
        }
        self.nodes
            .get_mut(&to)
            .unwrap()
            .inputs
            .insert((from, input, output));
        self.edges += 1;
        Ok(())
    }

    fn reaches(&self, from: AudioNodeId, target: AudioNodeId) -> bool {
        let mut visited = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(id) = stack.pop() {
            if id == target {
                return true;
            }
            if visited.insert(id) {
                stack.extend(self.nodes[&id].inputs.iter().map(|e| e.0));
            }
        }
        false
    }

    pub fn disconnect(&mut self, from: AudioNodeId, to: Option<AudioNodeId>) -> Result<(), String> {
        let mut remove = |node: &mut GraphNode| {
            let before = node.inputs.len();
            node.inputs.retain(|&(source, _, _)| source != from);
            self.edges -= before - node.inputs.len();
        };
        match to {
            Some(id) => {
                if let Some(node) = self.nodes.get_mut(&id) {
                    remove(node);
                }
            }
            None => self.nodes.values_mut().for_each(remove),
        }
        Ok(())
    }

    pub fn start(
        &mut self,
        node_id: AudioNodeId,
        when: f64,
        offset: f64,
        duration: Option<f64>,
    ) -> Result<(), String> {
        if self
            .nodes
            .get(&node_id)
            .is_some_and(|n| n.kind == AudioNodeKind::Buffer)
        {
            return self.start_buffer(node_id, when, offset, duration, &[(0.0, 1.0)], None);
        }
        let node = self.nodes.get_mut(&node_id).ok_or("Audio node not found")?;
        if !matches!(
            node.kind,
            AudioNodeKind::Oscillator | AudioNodeKind::Constant
        ) || node.started.is_some()
        {
            return Err("Audio source already started or invalid source".into());
        }
        node.started = Some(when.max(0.0));
        Ok(())
    }

    pub fn start_buffer(
        &mut self,
        id: AudioNodeId,
        when: f64,
        offset: f64,
        duration: Option<f64>,
        rates: &[(f64, f64)],
        loop_points: Option<(f64, f64)>,
    ) -> Result<(), String> {
        if rates.first().map(|r| r.0) != Some(0.0)
            || rates.len() > MAX_AUTOMATION_EVENTS
            || rates.iter().any(|&(t, r)| !t.is_finite() || !r.is_finite())
            || rates.windows(2).any(|r| r[0].0 > r[1].0)
        {
            return Err("Invalid audio playback timeline".into());
        }
        self.start_buffer_segments(
            id,
            when,
            offset,
            duration,
            rates.iter().copied(),
            loop_points,
        )
    }

    pub fn start_ramped_buffer(
        &mut self,
        id: AudioNodeId,
        when: f64,
        offset: f64,
        duration: Option<f64>,
        pitch: [AudioValue; 2],
        loop_points: Option<(f64, f64)>,
        frames: u32,
    ) -> Result<(), String> {
        let sr = f64::from(self.sample_rate);
        let rate_at = |frame: u32| compound_rate(&pitch[0], &pitch[1], f64::from(frame) / sr);
        let mut previous = None;
        let last = pitch
            .iter()
            .map(|p| p.events.last().unwrap().time)
            .fold(0., f64::max);
        let quantum = AUDIO_QUANTUM_FRAMES as u32;
        let last_block = (first_frame(last, sr / f64::from(quantum)) as u32)
            .min(frames.saturating_sub(1) / quantum);
        let changes = (0..=last_block * quantum)
            .step_by(AUDIO_QUANTUM_FRAMES)
            .filter_map(|frame| {
                let value = rate_at(frame);
                if previous == Some(value) {
                    None
                } else {
                    previous = Some(value);
                    Some((f64::from(frame) / sr, value))
                }
            });
        self.start_buffer_segments(id, when, offset, duration, changes, loop_points)
    }

    fn start_buffer_segments(
        &mut self,
        id: AudioNodeId,
        when: f64,
        offset: f64,
        duration: Option<f64>,
        rates: impl Iterator<Item = (f64, f64)>,
        loop_points: Option<(f64, f64)>,
    ) -> Result<(), String> {
        let node = self.nodes.get_mut(&id).ok_or("Audio node not found")?;
        if node.kind != AudioNodeKind::Buffer || node.started.is_some() {
            return Err("Audio source already started or invalid source".into());
        }
        let sr = f64::from(self.sample_rate);
        let buf_sr = f64::from(node.buffer_sample_rate);
        let len = node.buffer_channels.first().map_or(0, Vec::len) as f64;
        let when = when.max(0.0);
        node.started = Some(when);
        if len == 0.0 {
            // A null buffer finishes as soon as the renderer processes the source.
            node.natural_end = Some(0.0);
            return Ok(());
        }
        let region = loop_points.map(|(lo, hi)| {
            let lo = (lo * buf_sr).clamp(0.0, len);
            let hi = (hi * buf_sr).clamp(0.0, len);
            if lo < hi { (lo, hi) } else { (0.0, len) }
        });
        node.loop_region = region;
        let mut position = (offset * buf_sr).clamp(0.0, len);
        let mut remaining = duration.unwrap_or(f64::INFINITY) * buf_sr;
        let mut frame = when * sr;
        // Recover an integral frame supplied as frame / rate without rounding
        // genuine sub-sample starts to the nearest sample.
        let nearest = frame.round();
        if nearest / sr == when {
            frame = nearest;
        }
        let quantum = AUDIO_QUANTUM_FRAMES as f64;
        let mut rates = rates.peekable();
        while let Some((_, rate)) = rates.next() {
            let until = rates
                .peek()
                .map_or(f64::INFINITY, |r| first_frame(r.0, sr / quantum) * quantum);
            if until <= frame {
                continue;
            }
            if node.playback.is_empty()
                && let Some((lo, hi)) = region
            {
                if rate > 0.0 {
                    position = position.min(hi);
                }
                if rate < 0.0 {
                    position = position.max(lo);
                }
            }
            let step = rate * (buf_sr / sr);
            let segment = PlaybackSegment {
                frame,
                position,
                step,
            };
            let mut end = if remaining == 0.0 {
                frame
            } else if step == 0.0 {
                f64::INFINITY
            } else {
                frame + remaining / step.abs()
            };
            if region.is_none() {
                if step > 0.0 {
                    end = end.min(frame + (len - position) / step);
                }
                if step < 0.0 {
                    // Frame zero is playable in reverse, unlike the exclusive upper bound.
                    end = end.min((frame + position / -step).floor() + 1.0);
                }
            }
            node.playback.push(segment);
            if end <= until {
                node.natural_end = Some(end / sr);
                break;
            }
            remaining -= (until - frame) * step.abs();
            position = node.playback.last().unwrap().position_at(until, region);
            frame = until;
        }
        Ok(())
    }

    pub fn stop(&mut self, node_id: AudioNodeId, when: f64) -> Result<(), String> {
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or_else(|| "Audio node not found".to_owned())?;
        if node.started.is_none() {
            return Err("Audio source has not started".to_owned());
        }
        node.stopped = when.max(0.0);
        Ok(())
    }

    pub fn source_end_time(&self, id: AudioNodeId) -> Option<f64> {
        let node = self.nodes.get(&id)?;
        node.started?;
        Some(node.stopped.min(node.natural_end.unwrap_or(f64::INFINITY)))
    }

    pub fn render_quantum(
        &self,
        node_id: AudioNodeId,
        start_frame: usize,
    ) -> Result<[Vec<f32>; 2], String> {
        // For a seek, reconstruct only the history that could affect this block.
        let offset = start_frame % AUDIO_QUANTUM_FRAMES;
        let aligned = start_frame - offset;
        let mut stream = self.quanta_from(node_id, aligned);
        let block = stream.next().unwrap()?;
        if offset == 0 {
            return Ok(block);
        }
        let next = stream.next().unwrap()?;
        Ok(std::array::from_fn(|i| {
            [&block[i][offset..], &next[i][..offset]].concat()
        }))
    }

    pub fn render_quanta(
        &self,
        id: AudioNodeId,
    ) -> impl Iterator<Item = Result<[Vec<f32>; 2], String>> + '_ {
        self.quanta_from(id, 0)
    }

    pub fn render_channels(
        &self,
        id: AudioNodeId,
    ) -> impl Iterator<Item = Result<Vec<Vec<f32>>, String>> + '_ {
        self.channels_from(id, 0)
    }

    fn quanta_from(
        &self,
        id: AudioNodeId,
        frame: usize,
    ) -> impl Iterator<Item = Result<[Vec<f32>; 2], String>> + '_ {
        self.channels_from(id, frame)
            .map(|r| r.map(crate::channel_mix::stereo))
    }

    fn channels_from(
        &self,
        id: AudioNodeId,
        frame: usize,
    ) -> impl Iterator<Item = Result<Vec<Vec<f32>>, String>> + '_ {
        // Build the upstream order once per stream. Parallel paths share the
        // same quantum, and long chains do not consume the native call stack.
        let mut order = Vec::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![(id, false)];
        while let Some((current, ready)) = stack.pop() {
            if let Some(node) = self.nodes.get(&current) {
                if ready {
                    order.push((current, node));
                } else if seen.insert(current) {
                    stack.push((current, true));
                    stack.extend(node.inputs.iter().map(|e| (e.0, false)));
                }
            }
        }
        // A seek needs the tails of upstream filters, including cascaded delays.
        let warmup = if frame == 0 {
            0
        } else {
            order
                .iter()
                .map(|&(current, node)| match node.kind {
                    AudioNodeKind::WaveShaper
                        if node.oversample != 1 && !node.buffer_channels.is_empty() =>
                    {
                        1
                    }
                    AudioNodeKind::Oscillator if node.pitch.is_some() => {
                        frame / AUDIO_QUANTUM_FRAMES
                    }
                    AudioNodeKind::BiquadFilter => frame / AUDIO_QUANTUM_FRAMES,
                    AudioNodeKind::IirFilter => {
                        let taps = &self.iir_taps[&current];
                        if taps[1..].iter().any(|&(_, a)| a != 0.) {
                            frame / AUDIO_QUANTUM_FRAMES
                        } else {
                            (taps.len() - 1).div_ceil(AUDIO_QUANTUM_FRAMES)
                        }
                    }
                    AudioNodeKind::Delay => node.delay_blocks(self.sample_rate.into()),
                    AudioNodeKind::Convolver => node.buffer_channels.first().map_or(0, |c| {
                        c.len().saturating_sub(1).div_ceil(AUDIO_QUANTUM_FRAMES)
                    }),
                    _ => 0,
                })
                .fold(0usize, usize::saturating_add)
                .min(frame / AUDIO_QUANTUM_FRAMES)
        };
        let valid = !order.is_empty();
        let mut history = RenderHistory::default();
        let mut cache = BTreeMap::new();
        let mut stream = (frame - warmup * AUDIO_QUANTUM_FRAMES..)
            .step_by(AUDIO_QUANTUM_FRAMES)
            .map(move |frame| {
                for &(current, node) in &order {
                    self.render_node(current, node, frame, &mut cache, &mut history);
                }
                if !valid {
                    return Err("Audio node not found".to_owned());
                }
                Ok(cache
                    .remove(&id)
                    .unwrap_or_else(|| vec![vec![0.; AUDIO_QUANTUM_FRAMES]]))
            });
        for _ in 0..warmup {
            let _ = stream.next();
        }
        stream
    }

    fn render_node(
        &self,
        node_id: AudioNodeId,
        node: &GraphNode,
        start_frame: usize,
        cache: &mut BTreeMap<AudioNodeId, Vec<Vec<f32>>>,
        history: &mut RenderHistory,
    ) {
        use crate::channel_mix::sum;
        // An inactive buffer has one silent output channel. Leave its block
        // out of the cache so its consumers need not mix 128 zero samples.
        if node.kind == AudioNodeKind::Buffer {
            let sr = f64::from(self.sample_rate);
            let end = node.stopped.min(node.natural_end.unwrap_or(f64::INFINITY));
            if node.started.is_none_or(|start| {
                start > (start_frame as f64 + (AUDIO_QUANTUM_FRAMES - 1) as f64) / sr
            }) || end <= start_frame as f64 / sr
            {
                cache.remove(&node_id);
                return;
            }
        }
        let input_block = |source: AudioNodeId, output: usize| {
            let Some(b) = cache.get(&source) else {
                return &[][..];
            };
            if self.nodes[&source].kind == AudioNodeKind::ChannelSplitter {
                &b[output..output + 1]
            } else {
                b.as_slice()
            }
        };
        let sr = f64::from(self.sample_rate);
        let silence = |n| vec![vec![0.; AUDIO_QUANTUM_FRAMES]; n];
        let mut pcm = match node.kind {
            AudioNodeKind::Oscillator | AudioNodeKind::Constant | AudioNodeKind::Buffer => {
                silence(1)
            }
            _ => {
                let width = node.input_channels.map(usize::from).unwrap_or_else(|| {
                    node.inputs
                        .iter()
                        .filter(|(_, port, _)| *port == 0)
                        .map(|&(src, _, out)| input_block(src, out).len().max(1))
                        .max()
                        .unwrap_or(1)
                        .min(node.max_channels.into())
                });
                let width = if node.kind == AudioNodeKind::IirFilter {
                    history
                        .iir
                        .get(&node_id)
                        .and_then(|channels| {
                            channels
                                .iter()
                                .rposition(|state| state.iter().any(|&x| x != 0.))
                        })
                        .map_or(width, |last| width.max(last + 1))
                } else if node.kind == AudioNodeKind::BiquadFilter {
                    history
                        .biquad
                        .get(&node_id)
                        .and_then(|channels| {
                            channels
                                .iter()
                                .rposition(|state| state.iter().any(|&x| x != 0.))
                        })
                        .map_or(width, |last| width.max(last + 1))
                } else {
                    width
                };
                silence(width)
            }
        };
        match node.kind {
            AudioNodeKind::Constant => {
                for &(source, _, output) in &node.inputs {
                    sum(input_block(source, output), &mut pcm, false);
                }
                let param = node.parameter.as_ref().unwrap();
                for (i, value) in pcm[0].iter_mut().enumerate() {
                    let time = (start_frame + i) as f64 / sr;
                    *value = if node
                        .started
                        .is_some_and(|start| time >= start && time < node.stopped)
                    {
                        param.modulated_at(time, *value, 1.)
                    } else {
                        0.
                    };
                }
            }
            AudioNodeKind::Oscillator => {
                if let (Some(started), Some(param)) = (node.started, node.parameter.as_ref()) {
                    let local_frame = |time| {
                        (first_frame(time, sr) as usize)
                            .saturating_sub(start_frame)
                            .min(AUDIO_QUANTUM_FRAMES)
                    };
                    let mut i = local_frame(started);
                    let stop = local_frame(node.stopped);
                    if let Some([frequency, detune]) = node.pitch.as_deref() {
                        if i < stop {
                            let phase =
                                history.oscillator_phase.entry(node_id).or_insert_with(|| {
                                    let time = (start_frame + i) as f64 / sr;
                                    (time - started)
                                        * compound_rate(frequency, detune, time)
                                            .clamp(-sr / 2., sr / 2.)
                                });
                            for j in i..stop {
                                let t = (start_frame + j) as f64 / sr;
                                let step = compound_rate(frequency, detune, t)
                                    .clamp(-sr / 2., sr / 2.)
                                    / sr;
                                if step.abs() < 0.5 {
                                    if let Some(wave) = &node.wave {
                                        wave.render(
                                            &mut pcm[0][j..=j],
                                            *phase,
                                            step,
                                            history.waves.entry(node_id).or_default(),
                                        );
                                    } else {
                                        pcm[0][j] = (*phase * std::f64::consts::TAU).sin() as f32;
                                    }
                                }
                                *phase += step;
                            }
                        }
                    } else {
                        let phase0 = param.integral(started);
                        let mut part = param
                            .events
                            .partition_point(|event| event.time <= (start_frame + i) as f64 / sr)
                            .saturating_sub(1);
                        while i < stop {
                            let event = param.events[part];
                            part += 1;
                            let until = param
                                .events
                                .get(part)
                                .map_or(stop, |event| local_frame(event.time).min(stop));
                            if event.value.abs() < sr / 2. && i < until {
                                let time = (start_frame + i) as f64 / sr;
                                let cycles =
                                    event.integral + (time - event.time) * event.value - phase0;
                                let step = event.value / sr;
                                let samples = &mut pcm[0][i..until];
                                if let Some(wave) = &node.wave {
                                    wave.render(
                                        samples,
                                        cycles,
                                        step,
                                        history.waves.entry(node_id).or_default(),
                                    );
                                } else {
                                    crate::periodic_wave::sinusoid(samples, cycles, step, 0., 1.);
                                }
                            }
                            i = until;
                        }
                    }
                }
            }
            AudioNodeKind::Buffer => {
                if let Some(started) = node.started
                    && !node.buffer_channels.is_empty()
                {
                    let end = node.stopped.min(node.natural_end.unwrap_or(f64::INFINITY));
                    let first = (first_frame(started, sr) as usize).saturating_sub(start_frame);
                    let last = ((first_frame(end, sr) as usize).saturating_sub(start_frame))
                        .min(AUDIO_QUANTUM_FRAMES);
                    if first < last {
                        pcm.resize_with(node.buffer_channels.len(), || {
                            vec![0.; AUDIO_QUANTUM_FRAMES]
                        });
                    }
                    let len = node.buffer_channels[0].len();
                    let mut i = first;
                    let mut part = node
                        .playback
                        .partition_point(|s| s.frame <= start_frame as f64 + i as f64)
                        .saturating_sub(1);
                    while i < last {
                        let segment = &node.playback[part];
                        part += 1;
                        let limit = node.playback.get(part).map_or(last, |s| {
                            ((s.frame.ceil() as usize).saturating_sub(start_frame)).min(last)
                        });
                        let pos = segment.position_at((start_frame + i) as f64, node.loop_region);
                        if node.loop_region.is_none()
                            && segment.step == 1.0
                            && pos >= 0.0
                            && pos.fract() == 0.0
                        {
                            let index = pos as usize;
                            let n = (limit - i).min(len.saturating_sub(index));
                            if n != 0 {
                                for (dst, src) in pcm.iter_mut().zip(&node.buffer_channels) {
                                    dst[i..i + n].copy_from_slice(&src[index..index + n]);
                                }
                            }
                            i = limit;
                            continue;
                        }
                        for i in i..limit {
                            let frame = (start_frame + i) as f64;
                            let pos = segment.position_at(frame, node.loop_region);
                            if pos < 0.0 {
                                continue;
                            }
                            let idx = pos.floor() as usize;
                            if idx >= len {
                                continue;
                            }
                            let frac = (pos - (idx as f64)) as f32;
                            let next = if let Some((lo, hi)) = node.loop_region
                                && pos < hi
                                && (idx + 1) as f64 >= hi
                            {
                                lo.floor() as usize
                            } else {
                                idx + 1
                            };
                            for (dst, src) in pcm.iter_mut().zip(&node.buffer_channels) {
                                let a = src[idx];
                                let slope = if let Some(&b) = src.get(next) {
                                    b - a
                                } else {
                                    // Continue the last interval through the fractional tail.
                                    a - src[idx.saturating_sub(1)]
                                };
                                dst[i] = a + slope * frac;
                            }
                        }
                        i = limit;
                    }
                }
            }
            AudioNodeKind::BiquadFilter => {
                let mut controls: [Vec<Vec<f32>>; 4] = Default::default();
                for &(source, input, output) in &node.inputs {
                    let src = input_block(source, output);
                    if src.is_empty() {
                        continue;
                    }
                    if input == 0 {
                        sum(src, &mut pcm, node.discrete);
                    } else {
                        let buffer = &mut controls[input - 1];
                        if buffer.is_empty() {
                            *buffer = silence(1);
                        }
                        sum(src, buffer, false);
                    }
                }
                self.biquads[&node_id].render(
                    &mut pcm,
                    history.biquad.entry(node_id).or_default(),
                    &controls,
                    start_frame,
                    sr,
                );
            }
            AudioNodeKind::WaveShaper
            | AudioNodeKind::Delay
            | AudioNodeKind::IirFilter
            | AudioNodeKind::Gain
            | AudioNodeKind::StereoPanner
            | AudioNodeKind::Destination
            | AudioNodeKind::ChannelMerger
            | AudioNodeKind::ChannelSplitter
            | AudioNodeKind::Convolver => {
                let mut modulation = Vec::new();
                for &(source, input, output) in &node.inputs {
                    let src = input_block(source, output);
                    if src.is_empty() {
                        continue;
                    }
                    if node.kind == AudioNodeKind::ChannelMerger {
                        sum(src, &mut pcm[input..input + 1], node.discrete);
                    } else if matches!(
                        node.kind,
                        AudioNodeKind::Delay | AudioNodeKind::Gain | AudioNodeKind::StereoPanner
                    ) && input == 1
                    {
                        if modulation.is_empty() {
                            modulation = silence(1);
                        }
                        sum(src, &mut modulation, false);
                    } else {
                        sum(src, &mut pcm, node.discrete);
                    }
                }
                if node.kind == AudioNodeKind::IirFilter {
                    let taps = &self.iir_taps[&node_id];
                    let state = history.iir.entry(node_id).or_default();
                    state.resize_with(pcm.len(), || vec![0.; taps.len()]);
                    // Transposed direct form II; the final state slot stays zero.
                    for (channel, delay) in pcm.iter_mut().zip(state) {
                        for sample in channel {
                            let x = f64::from(*sample);
                            let y = taps[0].0 * x + delay[0];
                            for (k, &(b, a)) in taps.iter().enumerate().skip(1) {
                                delay[k - 1] = b * x - a * y + delay[k];
                            }
                            *sample = y as f32;
                        }
                    }
                }
                if node.kind == AudioNodeKind::WaveShaper
                    && let Some(curve) = node.buffer_channels.first()
                {
                    if node.oversample == 1 {
                        crate::waveshaper::apply_curve(&mut pcm, curve);
                    } else {
                        history.shapers.entry(node_id).or_default().process(
                            &mut pcm,
                            curve,
                            node.oversample,
                        );
                    }
                }
                if node.kind == AudioNodeKind::Delay {
                    pcm = history
                        .delays
                        .entry(node_id)
                        .or_insert_with(|| crate::delay::DelayLine::new(node.delay_blocks(sr)))
                        .render(
                            pcm,
                            node.parameter.as_ref().unwrap(),
                            &modulation,
                            start_frame,
                            sr,
                            node.discrete,
                        );
                }
                if node.kind == AudioNodeKind::Gain {
                    let gain = node.parameter.as_ref().unwrap();
                    if modulation.is_empty() && gain.events.len() == 1 {
                        let v = gain.modulated_at(0., 0., 1.);
                        if v != 1. {
                            for channel in &mut pcm {
                                for sample in channel {
                                    *sample *= v;
                                }
                            }
                        }
                    } else {
                        for i in 0..AUDIO_QUANTUM_FRAMES {
                            let v = gain.modulated_at(
                                (start_frame + i) as f64 / sr,
                                modulation.first().map_or(0., |m| m[i]),
                                1.,
                            );
                            for ch in &mut pcm {
                                ch[i] *= v;
                            }
                        }
                    }
                }
                if node.kind == AudioNodeKind::StereoPanner {
                    let mono = pcm.len() == 1;
                    if mono {
                        pcm.push(vec![0.; AUDIO_QUANTUM_FRAMES]);
                    }
                    let [left, right] = pcm.as_mut_slice() else {
                        unreachable!()
                    };
                    let param = node.parameter.as_ref().unwrap();
                    let mut previous = f32::NAN;
                    let (mut sin, mut cos) = (0., 0.);
                    for i in 0..AUDIO_QUANTUM_FRAMES {
                        let pan = param
                            .modulated_at(
                                (start_frame + i) as f64 / sr,
                                modulation.first().map_or(0., |m| m[i]),
                                0.,
                            )
                            .clamp(-1., 1.);
                        if pan != previous {
                            let x = f64::from(pan);
                            let angle = if mono {
                                (x + 1.) * 0.5
                            } else if x <= 0. {
                                x + 1.
                            } else {
                                x
                            };
                            (sin, cos) = (angle * std::f64::consts::FRAC_PI_2).sin_cos();
                            previous = pan;
                        }
                        let (l, r) = (f64::from(left[i]), f64::from(right[i]));
                        if mono {
                            left[i] = (l * cos) as f32;
                            right[i] = (l * sin) as f32;
                        } else if pan <= 0. {
                            left[i] = (l + r * cos) as f32;
                            right[i] = (r * sin) as f32;
                        } else {
                            left[i] = (l * cos) as f32;
                            right[i] = (r + l * sin) as f32;
                        }
                    }
                }
                if node.kind == AudioNodeKind::Convolver {
                    if node.buffer_channels.is_empty() {
                        for ch in &mut pcm {
                            ch.fill(0.);
                        }
                    } else {
                        let filter = history.filters.entry(node_id).or_insert_with(|| {
                            Box::new(crate::convolution::Convolution::new(&node.buffer_channels))
                        });
                        if pcm.len() == 2 {
                            filter.stereo_until = start_frame.saturating_add(
                                AUDIO_QUANTUM_FRAMES + node.buffer_channels[0].len() - 1,
                            );
                        }
                        let stereo =
                            node.buffer_channels.len() > 1 || start_frame < filter.stereo_until;
                        if pcm.len() == 1 {
                            pcm.push(if node.discrete && node.buffer_channels.len() == 1 {
                                vec![0.; AUDIO_QUANTUM_FRAMES]
                            } else {
                                pcm[0].clone()
                            });
                        }
                        let (l, r) = pcm.split_at_mut(1);
                        filter.process(&mut l[0], &mut r[0]);
                        if !stereo {
                            pcm.truncate(1);
                        }
                    }
                }
            }
        }
        cache.insert(node_id, pcm);
    }
}
