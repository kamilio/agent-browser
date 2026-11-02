use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_AUTOMATION_EVENTS: usize = 512;
const MAX_SHARED_AUDIO_QUEUE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
struct AutomationEvent {
    time: f64,
    value: f64,
    integral: f64,
}

#[derive(Clone, Debug)]
pub struct AudioValue {
    min: f64,
    max: f64,
    events: Vec<AutomationEvent>,
}

impl AudioValue {
    pub fn new(initial: f64, min: f64, max: f64) -> Self {
        let clamped = initial.clamp(min, max);
        Self {
            min,
            max,
            events: vec![AutomationEvent {
                time: 0.0,
                value: clamped,
                integral: 0.0,
            }],
        }
    }

    pub fn set(&mut self, value: f64, time: f64) -> Result<(), String> {
        if !value.is_finite() || !time.is_finite() || time < 0.0 {
            return Err("Invalid AudioValue parameter or time".to_owned());
        }
        let selected = value.clamp(self.min, self.max);
        if let Some(existing) = self
            .events
            .iter_mut()
            .find(|e| (e.time - time).abs() < f64::EPSILON)
        {
            existing.value = selected;
        } else {
            if self.events.len() >= MAX_AUTOMATION_EVENTS {
                return Err("Audio automation event limit exceeded".to_owned());
            }
            self.events.push(AutomationEvent {
                time,
                value: selected,
                integral: 0.0,
            });
            self.events.sort_by(|a, b| {
                a.time
                    .partial_cmp(&b.time)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        for i in 1..self.events.len() {
            let prev = self.events[i - 1];
            let dt = self.events[i].time - prev.time;
            self.events[i].integral = prev.integral + dt * prev.value;
        }
        Ok(())
    }

    pub fn at(&self, time: f64) -> f64 {
        self.find_event(time).value
    }

    fn modulated_at(&self, time: f64, input: f32, default: f32) -> f32 {
        let value = self.at(time) as f32 + input;
        if value.is_nan() {
            default
        } else {
            value.clamp(self.min as f32, self.max as f32)
        }
    }

    pub fn integral(&self, time: f64) -> f64 {
        let ev = self.find_event(time);
        ev.integral + (time - ev.time) * ev.value
    }

    pub fn release(&mut self, time: f64) {
        let val = self.at(time);
        let integ = self.integral(time);
        self.events = vec![AutomationEvent {
            time,
            value: val,
            integral: integ,
        }];
    }

    fn find_event(&self, time: f64) -> AutomationEvent {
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
        self.events[low]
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
const MAX_AUDIO_GRAPH_NODES: usize = 128;
const MAX_AUDIO_GRAPH_EDGES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AudioNodeId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioNodeKind {
    Constant,
    Oscillator,
    Gain,
    Buffer,
    Destination,
    ChannelMerger,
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
    inputs: BTreeSet<(AudioNodeId, usize)>,
    parameter: Option<AudioValue>,
    started: Option<f64>,
    stopped: f64,
    playback: Vec<PlaybackSegment>,
    loop_region: Option<(f64, f64)>,
    natural_end: Option<f64>,
    buffer_channels: Vec<Vec<f32>>,
    input_channels: Option<u8>,
    discrete: bool,
    buffer_sample_rate: u32,
}

pub struct NativeAudioGraph {
    pub sample_rate: u32,
    nodes: BTreeMap<AudioNodeId, GraphNode>,
    next_id: u64,
    edges: usize,
    filter_tail: usize,
    closed: bool,
}

impl NativeAudioGraph {
    pub fn new(sample_rate: u32) -> Result<Self, String> {
        if !(3_000..=384_000).contains(&sample_rate) {
            return Err("Invalid audio sample rate".to_owned());
        }
        Ok(Self {
            sample_rate,
            nodes: BTreeMap::new(),
            next_id: 1,
            edges: 0,
            filter_tail: 0,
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
        if self.nodes.len() >= MAX_AUDIO_GRAPH_NODES {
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
                started: None,
                stopped: f64::INFINITY,
                playback: Vec::new(),
                loop_region: None,
                natural_end: None,
                buffer_channels: Vec::new(),
                input_channels: None,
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

    pub fn create_gain(&mut self) -> Result<AudioNodeId, String> {
        self.alloc_node(
            AudioNodeKind::Gain,
            Some(AudioValue::new(1., f32::MIN.into(), f32::MAX.into())),
        )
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
            AudioNodeKind::Gain | AudioNodeKind::Convolver | AudioNodeKind::Destination
        ) || channels.is_some_and(|n| !matches!(n, 1 | 2))
        {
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
        self.filter_tail += len.saturating_sub(1);
        let node = self.nodes.get_mut(&id).unwrap();
        node.buffer_channels = impulse;
        node.input_channels = mono_input.then_some(1);
        Ok(id)
    }

    pub fn create_channel_merger(&mut self) -> Result<AudioNodeId, String> {
        self.alloc_node(AudioNodeKind::ChannelMerger, None)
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
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or_else(|| "Audio node not found".to_owned())?;
        let param = node
            .parameter
            .as_mut()
            .ok_or_else(|| "Audio node has no parameter".to_owned())?;
        param.set(value, time)
    }

    pub fn set_buffer(
        &mut self,
        node_id: AudioNodeId,
        channels: Vec<Vec<f32>>,
        sample_rate: u32,
    ) -> Result<(), String> {
        if !(3_000..=384_000).contains(&sample_rate)
            || channels.is_empty()
            || channels.len() > 2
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
        if input > usize::from(to_kind == AudioNodeKind::ChannelMerger) {
            return Err("Invalid audio input".to_owned());
        }
        self.connect_edge(from, to, input)
    }

    pub fn connect_constant_offset(
        &mut self,
        from: AudioNodeId,
        to: AudioNodeId,
    ) -> Result<(), String> {
        if self.nodes.get(&to).map(|n| n.kind) != Some(AudioNodeKind::Constant) {
            return Err("Expected a constant offset destination".into());
        }
        self.connect_edge(from, to, 0)
    }

    pub fn connect_gain_param(&mut self, from: AudioNodeId, to: AudioNodeId) -> Result<(), String> {
        if self.nodes.get(&to).map(|n| n.kind) != Some(AudioNodeKind::Gain) {
            return Err("Expected a gain parameter destination".into());
        }
        self.connect_edge(from, to, 1)
    }

    fn connect_edge(
        &mut self,
        from: AudioNodeId,
        to: AudioNodeId,
        input: usize,
    ) -> Result<(), String> {
        if self.nodes.get(&from).ok_or("Source node not found")?.kind == AudioNodeKind::Destination
        {
            return Err("Audio node has no matching input or output".into());
        }
        if self.nodes[&to].inputs.contains(&(from, input)) {
            return Ok(());
        }
        if self.edges >= MAX_AUDIO_GRAPH_EDGES {
            return Err("Audio connection limit exceeded".to_owned());
        }
        if self.reaches(from, to, &mut BTreeSet::new()) {
            return Err("Audio feedback cycles are unsupported".to_owned());
        }
        self.nodes
            .get_mut(&to)
            .unwrap()
            .inputs
            .insert((from, input));
        self.edges += 1;
        Ok(())
    }

    fn reaches(
        &self,
        curr: AudioNodeId,
        target: AudioNodeId,
        visited: &mut BTreeSet<AudioNodeId>,
    ) -> bool {
        if curr == target {
            return true;
        }
        if !visited.insert(curr) {
            return false;
        }
        if let Some(node) = self.nodes.get(&curr) {
            for &(inp, _) in &node.inputs {
                if self.reaches(inp, target, visited) {
                    return true;
                }
            }
        }
        false
    }

    pub fn disconnect(&mut self, from: AudioNodeId, to: Option<AudioNodeId>) -> Result<(), String> {
        let mut remove = |node: &mut GraphNode| {
            let before = node.inputs.len();
            node.inputs.retain(|&(source, _)| source != from);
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
        let node = self.nodes.get_mut(&id).ok_or("Audio node not found")?;
        if node.kind != AudioNodeKind::Buffer || node.started.is_some() {
            return Err("Audio source already started or invalid source".into());
        }
        if rates.first().map(|r| r.0) != Some(0.0)
            || rates.len() > MAX_AUTOMATION_EVENTS
            || rates.iter().any(|&(t, r)| !t.is_finite() || !r.is_finite())
            || rates.windows(2).any(|r| r[0].0 > r[1].0)
        {
            return Err("Invalid audio playback timeline".into());
        }
        let sr = f64::from(self.sample_rate);
        let buf_sr = f64::from(node.buffer_sample_rate);
        let len = node.buffer_channels.first().map_or(0, Vec::len) as f64;
        let when = when.max(0.0);
        node.started = Some(when);
        if len == 0.0 {
            node.natural_end = Some(when);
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
        let quantum = AUDIO_QUANTUM_FRAMES as f64;
        for (i, &(_, rate)) in rates.iter().enumerate() {
            let until = rates
                .get(i + 1)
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
        if self.filter_tail == 0 && start_frame.is_multiple_of(AUDIO_QUANTUM_FRAMES) {
            return self
                .render_node(
                    node_id,
                    start_frame,
                    &mut BTreeMap::new(),
                    &mut BTreeMap::new(),
                )
                .map(|(_, pcm)| pcm);
        }
        // For a seek, reconstruct only the history that could affect this block.
        let offset = start_frame % AUDIO_QUANTUM_FRAMES;
        let aligned = start_frame - offset;
        let warmup = self
            .filter_tail
            .div_ceil(AUDIO_QUANTUM_FRAMES)
            .min(aligned / AUDIO_QUANTUM_FRAMES);
        let mut stream = self.quanta_from(node_id, aligned - warmup * AUDIO_QUANTUM_FRAMES);
        for _ in 0..warmup {
            stream.next().unwrap()?;
        }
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

    fn quanta_from(
        &self,
        id: AudioNodeId,
        frame: usize,
    ) -> impl Iterator<Item = Result<[Vec<f32>; 2], String>> + '_ {
        let mut filters = BTreeMap::new();
        (frame..).step_by(AUDIO_QUANTUM_FRAMES).map(move |frame| {
            self.render_node(id, frame, &mut BTreeMap::new(), &mut filters)
                .map(|(_, pcm)| pcm)
        })
    }

    fn render_node(
        &self,
        node_id: AudioNodeId,
        start_frame: usize,
        cache: &mut BTreeMap<AudioNodeId, (bool, [Vec<f32>; 2])>,
        filters: &mut BTreeMap<AudioNodeId, Box<crate::convolution::Convolution>>,
    ) -> Result<(bool, [Vec<f32>; 2]), String> {
        if let Some(cached) = cache.get(&node_id) {
            return Ok(cached.clone());
        }
        let node = self
            .nodes
            .get(&node_id)
            .ok_or_else(|| "Audio node not found".to_owned())?;
        let mut ch0 = vec![0.0f32; AUDIO_QUANTUM_FRAMES];
        let mut ch1 = vec![0.0f32; AUDIO_QUANTUM_FRAMES];
        let sr = f64::from(self.sample_rate);

        let mut stereo = false;
        match node.kind {
            AudioNodeKind::Constant => {
                let mut modulation = [0.; AUDIO_QUANTUM_FRAMES];
                for &(source, _) in &node.inputs {
                    let (_, [left, right]) =
                        self.render_node(source, start_frame, cache, filters)?;
                    for i in 0..AUDIO_QUANTUM_FRAMES {
                        modulation[i] += 0.5 * left[i] + 0.5 * right[i];
                    }
                }
                let param = node.parameter.as_ref().unwrap();
                for i in 0..AUDIO_QUANTUM_FRAMES {
                    let time = (start_frame + i) as f64 / sr;
                    let value = param.modulated_at(time, modulation[i], 1.);
                    if node
                        .started
                        .is_some_and(|start| time >= start && time < node.stopped)
                    {
                        ch0[i] = value;
                        ch1[i] = value;
                    }
                }
            }
            AudioNodeKind::Oscillator => {
                if let (Some(started), Some(param)) = (node.started, node.parameter.as_ref()) {
                    let phase0 = param.integral(started);
                    for i in 0..AUDIO_QUANTUM_FRAMES {
                        let time = ((start_frame + i) as f64) / sr;
                        if time >= started && time < node.stopped {
                            let val = (2.0 * std::f64::consts::PI * (param.integral(time) - phase0))
                                .sin() as f32;
                            ch0[i] = val;
                            ch1[i] = val;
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
                    stereo = node.buffer_channels.len() == 2 && first < last;
                    let src0 = &node.buffer_channels[0];
                    let src1 = node.buffer_channels.get(1).unwrap_or(src0);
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
                            let n = (limit - i).min(src0.len().saturating_sub(index));
                            if n != 0 {
                                ch0[i..i + n].copy_from_slice(&src0[index..index + n]);
                                ch1[i..i + n].copy_from_slice(&src1[index..index + n]);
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
                            if idx >= src0.len() {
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
                            let a0 = src0[idx];
                            let b0 = src0.get(next).copied().unwrap_or(a0);
                            ch0[i] = a0 + (b0 - a0) * frac;
                            let a1 = src1[idx];
                            let b1 = src1.get(next).copied().unwrap_or(a1);
                            ch1[i] = a1 + (b1 - a1) * frac;
                        }
                        i = limit;
                    }
                }
            }
            AudioNodeKind::Gain
            | AudioNodeKind::Destination
            | AudioNodeKind::ChannelMerger
            | AudioNodeKind::Convolver => {
                let mut modulation = [0.; AUDIO_QUANTUM_FRAMES];
                for &(inp_id, input) in &node.inputs {
                    let (input_stereo, [in0, in1]) =
                        self.render_node(inp_id, start_frame, cache, filters)?;
                    if node.kind == AudioNodeKind::ChannelMerger
                        || (node.kind == AudioNodeKind::Gain && input == 1)
                    {
                        let channel = if node.kind == AudioNodeKind::Gain {
                            &mut modulation[..]
                        } else if input == 0 {
                            &mut ch0[..]
                        } else {
                            &mut ch1[..]
                        };
                        for i in 0..AUDIO_QUANTUM_FRAMES {
                            channel[i] += 0.5 * in0[i] + 0.5 * in1[i];
                        }
                        continue;
                    }
                    stereo |= input_stereo;
                    for i in 0..AUDIO_QUANTUM_FRAMES {
                        ch0[i] += in0[i];
                    }
                    if input_stereo || !node.discrete {
                        for i in 0..AUDIO_QUANTUM_FRAMES {
                            ch1[i] += in1[i];
                        }
                    }
                }
                stereo = match node.input_channels {
                    Some(1) => false,
                    Some(2) => true,
                    _ => stereo || node.kind == AudioNodeKind::ChannelMerger,
                };
                if !stereo {
                    if !node.discrete && node.input_channels == Some(1) {
                        for i in 0..AUDIO_QUANTUM_FRAMES {
                            ch0[i] = 0.5 * ch0[i] + 0.5 * ch1[i];
                        }
                    }
                    ch1.copy_from_slice(&ch0);
                }
                if node.kind == AudioNodeKind::Gain {
                    let gain = node.parameter.as_ref().unwrap();
                    for i in 0..AUDIO_QUANTUM_FRAMES {
                        let v = gain.modulated_at((start_frame + i) as f64 / sr, modulation[i], 1.);
                        ch0[i] *= v;
                        ch1[i] *= v;
                    }
                }
                if node.kind == AudioNodeKind::Convolver {
                    if node.buffer_channels.is_empty() {
                        ch0.fill(0.);
                        ch1.fill(0.);
                    } else {
                        let filter = filters.entry(node_id).or_insert_with(|| {
                            Box::new(crate::convolution::Convolution::new(&node.buffer_channels))
                        });
                        if stereo {
                            filter.stereo_until = start_frame.saturating_add(
                                AUDIO_QUANTUM_FRAMES + node.buffer_channels[0].len() - 1,
                            );
                        }
                        stereo =
                            node.buffer_channels.len() > 1 || start_frame < filter.stereo_until;
                        filter.process(&mut ch0, &mut ch1);
                    }
                }
            }
        }

        let out = (stereo, [ch0, ch1]);
        cache.insert(node_id, out.clone());
        Ok(out)
    }
}
