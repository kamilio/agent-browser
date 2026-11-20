pub mod audio_graph;
pub mod audio_hub;
pub mod mp4;
pub mod wasm_and_worker;
pub mod webgl_and_codecs;

pub use audio_graph::{
    AUDIO_QUANTUM_FRAMES, AudioHubMetrics, AudioNodeId, AudioNodeKind, AudioPacket, AudioSourceHub,
    AudioSourceHubLimits, AudioValue, NativeAudioGraph,
};
pub use audio_hub::{
    AudioSegment, AudioTranscriptSegment, ParticipantAudioHub, ParticipantAudioStats, compute_peak,
    compute_rms, encode_pcm16_wav, resample_linear,
};
pub use wasm_and_worker::{
    DEFAULT_MAX_WASM_MEMORY_PAGES, MediaError, WasmMeteringHost, WasmModuleMetadata,
    check_wasm_allowed, validate_wasm_module,
};

/// Configuration bounds for `PcmCapture` (`src/pcm-capture.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmCaptureOptions {
    pub sample_rate: usize,
    pub channels: u8,
    pub chunk_frames: usize,
    pub max_input_frames: usize,
    pub max_duration_frames: usize,
    pub max_chunks: usize,
}

/// Emitted PCM16 chunk with sequence and frame timing metadata (`src/pcm-capture.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmCaptureChunk {
    pub sequence: usize,
    pub start_frame: usize,
    pub start_ms: u64,
    pub source_end_frame: usize,
    pub frames: usize,
    pub pcm: Vec<u8>,
}

/// Bounded PCM16 audio capture accumulator (`src/pcm-capture.ts`).
#[derive(Debug, Clone)]
pub struct PcmCapture {
    options: PcmCaptureOptions,
    frame_bytes: usize,
    chunk_bytes: usize,
    paused: bool,
    finished: bool,
    source_frames: usize,
    saved_frames: usize,
    buffer: Vec<u8>,
    buffered_frames: usize,
    buffered_source_end_frame: usize,
    emitted_chunks: Vec<PcmCaptureChunk>,
}

impl PcmCapture {
    pub fn new(options: PcmCaptureOptions) -> Result<Self, String> {
        if !(8000..=96000).contains(&options.sample_rate)
            || !matches!(options.channels, 1 | 2)
            || options.chunk_frames == 0
            || options.max_input_frames == 0
            || options.max_duration_frames == 0
            || options.max_chunks == 0
            || options.chunk_frames > options.max_duration_frames
        {
            return Err("Invalid PCM capture format".to_owned());
        }
        let frame_bytes = usize::from(options.channels) * 2;
        let chunk_bytes = options.chunk_frames * frame_bytes;
        if chunk_bytes > 16 * 1024 * 1024
            || options.max_input_frames * frame_bytes > 16 * 1024 * 1024
        {
            return Err("PCM capture chunks and inputs must not exceed 16 MiB".to_owned());
        }
        Ok(Self {
            options,
            frame_bytes,
            chunk_bytes,
            paused: false,
            finished: false,
            source_frames: 0,
            saved_frames: 0,
            buffer: Vec::with_capacity(chunk_bytes),
            buffered_frames: 0,
            buffered_source_end_frame: 0,
            emitted_chunks: Vec::new(),
        })
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), String> {
        if self.finished {
            return Err("PCM capture is already finished".to_owned());
        }
        if paused && !self.paused {
            self.buffer.clear();
            self.buffered_frames = 0;
        }
        self.paused = paused;
        Ok(())
    }

    pub fn push(&mut self, pcm: &[u8], source_start_frame: usize) -> Result<(), String> {
        if self.finished {
            return Err("PCM capture is already finished".to_owned());
        }
        if pcm.is_empty()
            || !pcm.len().is_multiple_of(self.frame_bytes)
            || source_start_frame < self.source_frames
        {
            return Err(
                "Expected owned complete PCM16 frames and a nonoverlapping source offset"
                    .to_owned(),
            );
        }
        let frames = pcm.len() / self.frame_bytes;
        if frames > self.options.max_input_frames
            || source_start_frame + frames > self.options.max_duration_frames
        {
            return Err("PCM capture input or source duration exceeds its bound".to_owned());
        }
        self.source_frames = source_start_frame + frames;
        if self.paused {
            return Ok(());
        }
        let mut offset = 0usize;
        while offset < pcm.len() {
            let used_bytes = self.buffered_frames * self.frame_bytes;
            let copied = (self.chunk_bytes - used_bytes).min(pcm.len() - offset);
            self.buffer.extend_from_slice(&pcm[offset..offset + copied]);
            self.buffered_frames += copied / self.frame_bytes;
            offset += copied;
            self.buffered_source_end_frame = source_start_frame + offset / self.frame_bytes;
            if self.buffered_frames == self.options.chunk_frames {
                self.flush_buffer()?;
            }
        }
        Ok(())
    }

    fn flush_buffer(&mut self) -> Result<(), String> {
        if self.buffered_frames == 0 {
            return Ok(());
        }
        if self.emitted_chunks.len() >= self.options.max_chunks {
            return Err("PCM capture chunk limit exceeded".to_owned());
        }
        let start_frame = self.saved_frames;
        let start_ms = ((start_frame as u64) * 1000) / (self.options.sample_rate as u64);
        let frames = self.buffered_frames;
        let chunk = PcmCaptureChunk {
            sequence: self.emitted_chunks.len(),
            start_frame,
            start_ms,
            source_end_frame: self.buffered_source_end_frame,
            frames,
            pcm: std::mem::take(&mut self.buffer),
        };
        self.saved_frames += frames;
        self.buffered_frames = 0;
        self.emitted_chunks.push(chunk);
        Ok(())
    }

    pub fn finish(&mut self) -> Result<&[PcmCaptureChunk], String> {
        if !self.finished {
            self.flush_buffer()?;
            if self.saved_frames == 0 {
                return Err("Cannot finish empty PCM capture".to_owned());
            }
            self.finished = true;
        }
        Ok(&self.emitted_chunks)
    }

    pub fn chunks(&self) -> &[PcmCaptureChunk] {
        &self.emitted_chunks
    }
}

/// Configuration bounds for `PcmResampler` (`src/pcm-resampler.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmResamplerOptions {
    pub input_sample_rate: usize,
    pub output_sample_rate: usize,
    pub input_channels: u8,
    pub output_channels: u8,
    pub max_input_frames: usize,
    pub max_output_frames: usize,
}

/// Converts planar `f32` audio channels into interleaved little-endian PCM16 bytes at `output_sample_rate` (`src/pcm-resampler.ts`).
pub fn resample_planar_f32_to_pcm16(
    channels: &[Vec<f32>],
    options: PcmResamplerOptions,
) -> Result<Vec<u8>, String> {
    if !(8000..=96000).contains(&options.input_sample_rate)
        || !(8000..=96000).contains(&options.output_sample_rate)
        || !matches!(options.input_channels, 1 | 2)
        || !matches!(options.output_channels, 1 | 2)
        || channels.len() != usize::from(options.input_channels)
    {
        return Err("Invalid audio conversion format".to_owned());
    }
    let in_frames = channels.first().map_or(0, Vec::len);
    if in_frames == 0
        || in_frames > options.max_input_frames
        || channels.iter().any(|c| c.len() != in_frames)
    {
        return Err("Invalid planar audio frame count".to_owned());
    }
    let out_frames = ((in_frames as u64 * options.output_sample_rate as u64)
        / options.input_sample_rate as u64)
        .max(1) as usize;
    if out_frames > options.max_output_frames {
        return Err("Resampled output frame count exceeds max_output_frames".to_owned());
    }
    let resampled_ch0 = resample_linear(
        &channels[0],
        options.input_sample_rate as u32,
        options.output_sample_rate as u32,
    );
    let resampled_ch1 = if options.input_channels == 2 {
        Some(resample_linear(
            &channels[1],
            options.input_sample_rate as u32,
            options.output_sample_rate as u32,
        ))
    } else {
        None
    };
    let count = resampled_ch0.len().min(options.max_output_frames);
    let mut out = Vec::with_capacity(count * usize::from(options.output_channels) * 2);
    for (idx, &sample_left) in resampled_ch0.iter().enumerate().take(count) {
        let left = sample_left.clamp(-1.0, 1.0);
        let right = resampled_ch1.as_ref().map_or(left, |r| {
            r.get(idx).copied().unwrap_or(left).clamp(-1.0, 1.0)
        });
        let to_pcm16 = |s: f32| -> i16 { (s * 32767.0).round() as i16 };
        if options.output_channels == 1 {
            let mono = if options.input_channels == 2 {
                (left + right) * 0.5
            } else {
                left
            };
            out.extend_from_slice(&to_pcm16(mono).to_le_bytes());
        } else {
            out.extend_from_slice(&to_pcm16(left).to_le_bytes());
            out.extend_from_slice(&to_pcm16(right).to_le_bytes());
        }
    }
    Ok(out)
}

/// Audio recording lifecycle state and option validation (`src/audio-recording.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRecordingState {
    Idle,
    Recording,
    Stopping,
    Finished,
    Closed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioRecordingOptions {
    pub input_sample_rate: u32,
    pub input_channels: u8,
    pub max_input_frames: usize,
    pub max_source_frames: usize,
}

pub fn validate_audio_recording_options(
    options: AudioRecordingOptions,
) -> Result<AudioRecordingOptions, &'static str> {
    if !(8_000..=192_000).contains(&options.input_sample_rate) {
        return Err("Invalid audio recording sample rate");
    }
    if !matches!(options.input_channels, 1 | 2) {
        return Err("Invalid audio recording channel count");
    }
    if options.max_input_frames == 0 || options.max_source_frames == 0 {
        return Err("Invalid audio recording frame limits");
    }
    Ok(options)
}

pub use webgl_and_codecs::{
    Av1ObuPacket, CodecBitstreamEngine, DecodedVideoFrameI420, GrpcWebFrame, H264NalUnit,
    HevcNalUnit, OpusPacketToc, ProtobufField, ProtobufFieldValue, RpcValue, RtpPacketHeader,
    SchemaAgnosticZoomSignal, SimulcastSvcController, SimulcastSvcTarget, SoftwareWebGl2Context,
    UniversalRpcCodec, VideoAccelerationEngine, VideoColorStandard, Vp9FrameHeader, WebGlTexture2D,
    WebGlTextureFormat, ZoomAdaptiveJitterBuffer, ZoomGalleryTile, ZoomRwgMediaPacket,
    ZoomWebGlGalleryCompositor, decompress_deflate, decompress_gzip, encode_gzip_stored,
};
