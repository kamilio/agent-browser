use std::collections::BTreeSet;

/// Represents a single recorded action frame in an `agent-browser-trace-v1` timeline.
///
/// Mirrors `src/session-trace.ts` and `src/trace-review.ts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceFrameRecord {
    pub sequence: usize,
    pub command: String,
    pub outcome: String,
    pub url: String,
    pub title: String,
    pub aria_yaml: String,
    pub network_count: usize,
}

/// Difference between two ARIA snapshots across trace frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceSnapshotDiff {
    pub from_sequence: usize,
    pub to_sequence: usize,
    pub added_lines: Vec<String>,
    pub removed_lines: Vec<String>,
    pub unchanged_count: usize,
}

/// Computes the line-level structural diff between two ARIA YAML snapshots.
pub fn diff_aria_snapshots(
    from_sequence: usize,
    from_yaml: &str,
    to_sequence: usize,
    to_yaml: &str,
) -> TraceSnapshotDiff {
    let from_set: BTreeSet<&str> = from_yaml
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let to_set: BTreeSet<&str> = to_yaml
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let added_lines: Vec<String> = to_set
        .difference(&from_set)
        .map(|s| (*s).to_owned())
        .collect();
    let removed_lines: Vec<String> = from_set
        .difference(&to_set)
        .map(|s| (*s).to_owned())
        .collect();
    let unchanged_count = from_set.intersection(&to_set).count();

    TraceSnapshotDiff {
        from_sequence,
        to_sequence,
        added_lines,
        removed_lines,
        unchanged_count,
    }
}

/// Session trace recorder and reviewer (`agent-browser-trace-v1`).
#[derive(Clone, Debug, Default)]
pub struct SessionTraceRecorder {
    recording: bool,
    max_frames: usize,
    dropped_frames: usize,
    frames: Vec<TraceFrameRecord>,
}

impl SessionTraceRecorder {
    pub fn new(max_frames: usize) -> Self {
        Self {
            recording: true,
            max_frames: max_frames.clamp(1, 512),
            dropped_frames: 0,
            frames: Vec::new(),
        }
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    pub fn stop(&mut self) {
        self.recording = false;
    }

    pub fn frames(&self) -> &[TraceFrameRecord] {
        &self.frames
    }

    pub fn dropped_frames(&self) -> usize {
        self.dropped_frames
    }

    pub fn record_frame(
        &mut self,
        command: &str,
        outcome: &str,
        url: &str,
        title: &str,
        aria_yaml: String,
        network_count: usize,
    ) {
        if !self.recording {
            return;
        }
        let seq = self.frames.len() + self.dropped_frames;
        if self.frames.len() >= self.max_frames {
            self.dropped_frames += 1;
            return;
        }
        self.frames.push(TraceFrameRecord {
            sequence: seq,
            command: command.to_owned(),
            outcome: outcome.to_owned(),
            url: url.to_owned(),
            title: title.to_owned(),
            aria_yaml,
            network_count,
        });
    }

    pub fn diff_frames(&self, from_idx: usize, to_idx: usize) -> Option<TraceSnapshotDiff> {
        let f1 = self.frames.get(from_idx)?;
        let f2 = self.frames.get(to_idx)?;
        Some(diff_aria_snapshots(
            f1.sequence,
            &f1.aria_yaml,
            f2.sequence,
            &f2.aria_yaml,
        ))
    }

    pub fn render_review_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Session Trace Review (`agent-browser-trace-v1`)\n\n");
        out.push_str(&format!(
            "- **Frames Recorded**: {}\n- **Dropped Frames**: {}\n\n",
            self.frames.len(),
            self.dropped_frames
        ));
        for frame in &self.frames {
            out.push_str(&format!(
                "## Frame {} · `{}` ({})\n- **URL**: `{}`\n- **Title**: {}\n- **Network Requests**: {}\n\n```yaml\n{}\n```\n\n",
                frame.sequence,
                frame.command,
                frame.outcome,
                frame.url,
                frame.title,
                frame.network_count,
                frame.aria_yaml.trim()
            ));
        }
        out
    }
}

/// Human-readable panels (`snapshot_text`, `network_text`, `metadata_text`) for an interactive
/// trace review UI frame (`src/trace-review.ts` & `src/trace-view.ts` `describeTraceFrame`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceFrameDescription {
    pub snapshot_text: String,
    pub network_text: String,
    pub metadata_text: String,
}

pub fn describe_trace_frame(frame: &TraceFrameRecord) -> TraceFrameDescription {
    let snapshot_text = if frame.aria_yaml.trim().is_empty() {
        "No accessibility snapshot recorded.".to_owned()
    } else {
        frame.aria_yaml.trim().to_owned()
    };
    let network_text = format!(
        "{} network request(s) recorded in frame.",
        frame.network_count
    );
    let metadata_text = format!(
        "Frame #{} · {} ({}) · URL: {} · Title: {}",
        frame.sequence + 1,
        frame.command,
        frame.outcome,
        frame.url,
        frame.title
    );
    TraceFrameDescription {
        snapshot_text,
        network_text,
        metadata_text,
    }
}
