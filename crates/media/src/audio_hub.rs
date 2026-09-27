use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct ParticipantAudioStats {
    pub user_id: String,
    pub display_name: String,
    pub is_host: bool,
    pub muted: bool,
    pub speaking: bool,
    pub total_samples_16khz: usize,
    pub duration_ms: u64,
    pub rms_energy: f32,
    pub peak_amplitude: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioTranscriptSegment {
    pub user_id: String,
    pub display_name: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub rms_energy: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioSegment {
    pub user_id: String,
    pub display_name: String,
    pub timestamp_ms: u64,
    pub sample_rate_hz: u32,
    pub samples: Vec<f32>,
    pub rms_energy: f32,
    pub voice_active: bool,
}

#[derive(Clone, Debug)]
struct ParticipantTrack {
    user_id: String,
    display_name: String,
    is_host: bool,
    muted: bool,
    samples_16khz: Vec<f32>,
    last_rms: f32,
    peak: f32,
}

#[derive(Clone, Debug)]
pub struct ParticipantAudioHub {
    target_sample_rate_hz: u32,
    vad_rms_threshold: f32,
    participants: BTreeMap<String, ParticipantTrack>,
    mixed_samples_16khz: Vec<f32>,
    segments: Vec<AudioSegment>,
    transcripts: Vec<AudioTranscriptSegment>,
}

impl Default for ParticipantAudioHub {
    fn default() -> Self {
        Self::new(16_000)
    }
}

impl ParticipantAudioHub {
    pub fn new(target_sample_rate_hz: u32) -> Self {
        Self {
            target_sample_rate_hz: target_sample_rate_hz.max(8_000),
            vad_rms_threshold: 0.015,
            participants: BTreeMap::new(),
            mixed_samples_16khz: Vec::new(),
            segments: Vec::new(),
            transcripts: Vec::new(),
        }
    }

    pub fn target_sample_rate_hz(&self) -> u32 {
        self.target_sample_rate_hz
    }

    pub fn register_participant(
        &mut self,
        user_id: &str,
        display_name: &str,
        is_host: bool,
        muted: bool,
    ) {
        let entry = self
            .participants
            .entry(user_id.to_owned())
            .or_insert_with(|| ParticipantTrack {
                user_id: user_id.to_owned(),
                display_name: display_name.to_owned(),
                is_host,
                muted,
                samples_16khz: Vec::new(),
                last_rms: 0.0,
                peak: 0.0,
            });
        if !display_name.is_empty() {
            entry.display_name = display_name.to_owned();
        }
        entry.is_host = is_host;
        entry.muted = muted;
    }

    pub fn capture_participant_pcm(
        &mut self,
        user_id: &str,
        display_name: &str,
        samples: &[f32],
        source_sample_rate_hz: u32,
        timestamp_ms: u64,
    ) -> AudioSegment {
        let resampled = resample_linear(samples, source_sample_rate_hz, self.target_sample_rate_hz);
        let rms = compute_rms(&resampled);
        let peak = compute_peak(&resampled);
        let voice_active = rms >= self.vad_rms_threshold;

        let entry = self
            .participants
            .entry(user_id.to_owned())
            .or_insert_with(|| ParticipantTrack {
                user_id: user_id.to_owned(),
                display_name: if display_name.is_empty() {
                    user_id.to_owned()
                } else {
                    display_name.to_owned()
                },
                is_host: false,
                muted: false,
                samples_16khz: Vec::new(),
                last_rms: 0.0,
                peak: 0.0,
            });
        if !display_name.is_empty() {
            entry.display_name = display_name.to_owned();
        }
        entry.last_rms = rms;
        entry.peak = entry.peak.max(peak);
        entry.samples_16khz.extend_from_slice(&resampled);

        // Append/mix into master recording buffer
        self.mixed_samples_16khz.extend_from_slice(&resampled);

        let seg = AudioSegment {
            user_id: user_id.to_owned(),
            display_name: entry.display_name.clone(),
            timestamp_ms,
            sample_rate_hz: self.target_sample_rate_hz,
            samples: resampled,
            rms_energy: rms,
            voice_active,
        };
        self.segments.push(seg.clone());
        seg
    }

    pub fn participant_stats(&self) -> Vec<ParticipantAudioStats> {
        self.participants
            .values()
            .map(|p| {
                let duration_ms = (p.samples_16khz.len() as u64 * 1_000)
                    / u64::from(self.target_sample_rate_hz.max(1));
                ParticipantAudioStats {
                    user_id: p.user_id.clone(),
                    display_name: p.display_name.clone(),
                    is_host: p.is_host,
                    muted: p.muted,
                    speaking: !p.muted && p.last_rms >= self.vad_rms_threshold,
                    total_samples_16khz: p.samples_16khz.len(),
                    duration_ms,
                    rms_energy: p.last_rms,
                    peak_amplitude: p.peak,
                }
            })
            .collect()
    }

    pub fn active_speakers(&self) -> Vec<ParticipantAudioStats> {
        self.participant_stats()
            .into_iter()
            .filter(|s| s.speaking)
            .collect()
    }

    pub fn segments(&self) -> &[AudioSegment] {
        &self.segments
    }

    pub fn participant_samples(&self, user_id: &str) -> Option<&[f32]> {
        self.participants
            .get(user_id)
            .map(|p| p.samples_16khz.as_slice())
    }

    pub fn mixed_samples(&self) -> &[f32] {
        &self.mixed_samples_16khz
    }

    pub fn export_participant_wav(&self, user_id: &str) -> Option<Vec<u8>> {
        let track = self.participants.get(user_id)?;
        Some(encode_pcm16_wav(
            &track.samples_16khz,
            self.target_sample_rate_hz,
        ))
    }

    pub fn export_mixed_wav(&self) -> Vec<u8> {
        encode_pcm16_wav(&self.mixed_samples_16khz, self.target_sample_rate_hz)
    }

    pub fn push_transcript_segment(
        &mut self,
        user_id: &str,
        display_name: &str,
        start_ms: u64,
        end_ms: u64,
        text: &str,
    ) -> AudioTranscriptSegment {
        let rms = self.participants.get(user_id).map_or(0.0, |p| p.last_rms);
        let resolved_name = if !display_name.is_empty() {
            display_name.to_owned()
        } else {
            self.participants
                .get(user_id)
                .map_or_else(|| user_id.to_owned(), |p| p.display_name.clone())
        };
        let seg = AudioTranscriptSegment {
            user_id: user_id.to_owned(),
            display_name: resolved_name,
            start_ms,
            end_ms: end_ms.max(start_ms),
            text: text.to_owned(),
            rms_energy: rms,
        };
        self.transcripts.push(seg.clone());
        seg
    }

    pub fn transcript_segments(&self) -> &[AudioTranscriptSegment] {
        &self.transcripts
    }

    pub fn export_webvtt(&self) -> String {
        let mut out = String::from("WEBVTT\n\n");
        for (idx, seg) in self.transcripts.iter().enumerate() {
            out.push_str(&format!(
                "{}\n{} --> {}\n<v {}>{}\n\n",
                idx + 1,
                format_vtt_timestamp(seg.start_ms),
                format_vtt_timestamp(seg.end_ms),
                seg.display_name,
                seg.text
            ));
        }
        out
    }

    pub fn clear(&mut self) {
        self.participants.clear();
        self.mixed_samples_16khz.clear();
        self.segments.clear();
        self.transcripts.clear();
    }
}

pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let clamped = f64::from(s.clamp(-1.0, 1.0));
            clamped * clamped
        })
        .sum();
    (sum_sq / (samples.len() as f64)).sqrt() as f32
}

pub fn compute_peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |acc, &s| acc.max(s.abs().min(1.0)))
}

pub fn resample_linear(samples: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let src_rate = src_rate.max(1);
    let dst_rate = dst_rate.max(1);
    if src_rate == dst_rate {
        return samples.to_vec();
    }
    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    let out_len = ((samples.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - (idx as f64)) as f32;
        let s0 = samples[idx.min(samples.len() - 1)];
        let s1 = samples[(idx + 1).min(samples.len() - 1)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

pub fn encode_pcm16_wav(samples: &[f32], sample_rate_hz: u32) -> Vec<u8> {
    let num_channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let byte_rate: u32 = sample_rate_hz * u32::from(num_channels) * u32::from(bits_per_sample / 8);
    let block_align: u16 = num_channels * (bits_per_sample / 8);
    let data_bytes_len: u32 = (samples.len() * 2) as u32;
    let riff_chunk_size: u32 = 36 + data_bytes_len;

    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_chunk_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    out.extend_from_slice(&num_channels.to_le_bytes());
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes_len.to_le_bytes());

    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let pcm16 = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&pcm16.to_le_bytes());
    }
    out
}

fn format_vtt_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1_000;
    let millis = ms % 1_000;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}
