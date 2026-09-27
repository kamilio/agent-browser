use agent_browser_browsh::{BrowshColorMode, BrowshConfig};
use agent_browser_layout::MarkdownRenderOptions;

use crate::session::BrowserSession;
use crate::zoom::ZoomMeetingConnector;

#[derive(Clone, Debug, PartialEq)]
pub enum WorkerAction {
    Navigate {
        url: String,
        html: String,
    },
    Snapshot,
    Click {
        target: String,
    },
    Fill {
        target: String,
        value: String,
    },
    ExtractMarkdown,
    JoinZoom {
        meeting_url: String,
        display_name: String,
        custom_html: Option<String>,
    },
    PushParticipantAudio {
        user_id: String,
        display_name: String,
        samples: Vec<f32>,
        sample_rate_hz: u32,
    },
    AudioStats,
    PushCaption {
        user_id: String,
        display_name: String,
        start_ms: u64,
        end_ms: u64,
        text: String,
    },
    ExportWebVtt,
    ExtractTables,
    ExportState,
    ImportState {
        state_json: String,
    },
    AriaSnapshot,
    ServeMarkdown,
    BrowshPreview {
        cols: usize,
        rows: usize,
    },
    LeaveZoom,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkerResponse {
    pub status: u16,
    pub ok: bool,
    pub action: String,
    pub snapshot_tree: Option<String>,
    pub markdown: Option<String>,
    pub meeting_number: Option<String>,
    pub active_speakers: Vec<String>,
    pub wav_byte_len: usize,
    pub error: Option<String>,
}

impl WorkerResponse {
    pub fn to_json(&self) -> String {
        let speakers_json = self
            .active_speakers
            .iter()
            .map(|s| format!("\"{}\"", escape_json(s)))
            .collect::<Vec<_>>()
            .join(",");
        let snap_field = self
            .snapshot_tree
            .as_ref()
            .map_or_else(|| "null".to_owned(), |s| format!("\"{}\"", escape_json(s)));
        let md_field = self
            .markdown
            .as_ref()
            .map_or_else(|| "null".to_owned(), |s| format!("\"{}\"", escape_json(s)));
        let meeting_field = self
            .meeting_number
            .as_ref()
            .map_or_else(|| "null".to_owned(), |s| format!("\"{}\"", escape_json(s)));
        let err_field = self
            .error
            .as_ref()
            .map_or_else(|| "null".to_owned(), |s| format!("\"{}\"", escape_json(s)));

        format!(
            r#"{{"status":{},"ok":{},"action":"{}","snapshotTree":{},"markdown":{},"meetingNumber":{},"activeSpeakers":[{}],"wavByteLen":{},"error":{}}}"#,
            self.status,
            self.ok,
            escape_json(&self.action),
            snap_field,
            md_field,
            meeting_field,
            speakers_json,
            self.wav_byte_len,
            err_field
        )
    }
}

pub fn execute_worker_action(session: &mut BrowserSession, action: WorkerAction) -> WorkerResponse {
    match action {
        WorkerAction::Navigate { url, html } => match session.navigate_html(&url, &html) {
            Ok(_) => {
                let tree = session.snapshot().ok().map(|s| s.format_tree());
                WorkerResponse {
                    status: 200,
                    ok: true,
                    action: "navigate".to_owned(),
                    snapshot_tree: tree,
                    markdown: None,
                    meeting_number: None,
                    active_speakers: Vec::new(),
                    wav_byte_len: 0,
                    error: None,
                }
            }
            Err(e) => error_response("navigate", e.to_string()),
        },
        WorkerAction::Snapshot => match session.snapshot() {
            Ok(snap) => WorkerResponse {
                status: 200,
                ok: true,
                action: "snapshot".to_owned(),
                snapshot_tree: Some(snap.format_tree()),
                markdown: None,
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: 0,
                error: None,
            },
            Err(e) => error_response("snapshot", e.to_string()),
        },
        WorkerAction::Click { target } => match session.click(&target) {
            Ok(_) => {
                let tree = session.snapshot().ok().map(|s| s.format_tree());
                WorkerResponse {
                    status: 200,
                    ok: true,
                    action: "click".to_owned(),
                    snapshot_tree: tree,
                    markdown: None,
                    meeting_number: None,
                    active_speakers: Vec::new(),
                    wav_byte_len: 0,
                    error: None,
                }
            }
            Err(e) => error_response("click", e.to_string()),
        },
        WorkerAction::Fill { target, value } => match session.fill(&target, &value) {
            Ok(_) => {
                let tree = session.snapshot().ok().map(|s| s.format_tree());
                WorkerResponse {
                    status: 200,
                    ok: true,
                    action: "fill".to_owned(),
                    snapshot_tree: tree,
                    markdown: None,
                    meeting_number: None,
                    active_speakers: Vec::new(),
                    wav_byte_len: 0,
                    error: None,
                }
            }
            Err(e) => error_response("fill", e.to_string()),
        },
        WorkerAction::ExtractMarkdown => match session.markdown() {
            Ok(md) => WorkerResponse {
                status: 200,
                ok: true,
                action: "extract_markdown".to_owned(),
                snapshot_tree: None,
                markdown: Some(md),
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: 0,
                error: None,
            },
            Err(e) => error_response("extract_markdown", e.to_string()),
        },
        WorkerAction::JoinZoom {
            meeting_url,
            display_name,
            custom_html,
        } => match ZoomMeetingConnector::join_meeting(
            session,
            &meeting_url,
            &display_name,
            custom_html.as_deref(),
        ) {
            Ok(report) => {
                let tree = session.snapshot().ok().map(|s| s.format_tree());
                WorkerResponse {
                    status: 200,
                    ok: true,
                    action: "join_zoom".to_owned(),
                    snapshot_tree: tree,
                    markdown: None,
                    meeting_number: Some(report.route.meeting_number),
                    active_speakers: report
                        .participants
                        .into_iter()
                        .filter(|p| p.speaking)
                        .map(|p| p.display_name)
                        .collect(),
                    wav_byte_len: session.export_mixed_wav().map_or(0, |w| w.len()),
                    error: None,
                }
            }
            Err(e) => error_response("join_zoom", e.to_string()),
        },
        WorkerAction::PushParticipantAudio {
            user_id,
            display_name,
            samples,
            sample_rate_hz,
        } => {
            let res = session.page_mut().and_then(|page| {
                page.with_audio_hub_mut(|hub| {
                    hub.capture_participant_pcm(
                        &user_id,
                        &display_name,
                        &samples,
                        sample_rate_hz,
                        0,
                    );
                    let speakers = hub
                        .active_speakers()
                        .into_iter()
                        .map(|p| p.display_name)
                        .collect::<Vec<_>>();
                    let wav_len = hub.export_mixed_wav().len();
                    (speakers, wav_len)
                })
            });
            match res {
                Ok((active_speakers, wav_byte_len)) => WorkerResponse {
                    status: 200,
                    ok: true,
                    action: "push_participant_audio".to_owned(),
                    snapshot_tree: None,
                    markdown: None,
                    meeting_number: None,
                    active_speakers,
                    wav_byte_len,
                    error: None,
                },
                Err(e) => error_response("push_participant_audio", e.to_string()),
            }
        }
        WorkerAction::PushCaption {
            user_id,
            display_name,
            start_ms,
            end_ms,
            text,
        } => match ZoomMeetingConnector::push_caption(
            session,
            &user_id,
            &display_name,
            start_ms,
            end_ms,
            &text,
        ) {
            Ok(_) => WorkerResponse {
                status: 200,
                ok: true,
                action: "push_caption".to_owned(),
                snapshot_tree: None,
                markdown: ZoomMeetingConnector::export_transcript_webvtt(session).ok(),
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: session.export_mixed_wav().map_or(0, |w| w.len()),
                error: None,
            },
            Err(e) => error_response("push_caption", e.to_string()),
        },
        WorkerAction::ExportWebVtt => match ZoomMeetingConnector::export_transcript_webvtt(session)
        {
            Ok(vtt) => WorkerResponse {
                status: 200,
                ok: true,
                action: "export_webvtt".to_owned(),
                snapshot_tree: None,
                markdown: Some(vtt),
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: session.export_mixed_wav().map_or(0, |w| w.len()),
                error: None,
            },
            Err(e) => error_response("export_webvtt", e.to_string()),
        },
        WorkerAction::ExtractTables => match session.extract_tables() {
            Ok(tables) => WorkerResponse {
                status: 200,
                ok: true,
                action: "extract_tables".to_owned(),
                snapshot_tree: None,
                markdown: Some(
                    tables
                        .iter()
                        .map(|t| t.to_markdown())
                        .collect::<Vec<_>>()
                        .join(
                            "

",
                        ),
                ),
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: 0,
                error: None,
            },
            Err(e) => error_response("extract_tables", e.to_string()),
        },
        WorkerAction::ExportState => match session.export_state_json() {
            Ok(json) => WorkerResponse {
                status: 200,
                ok: true,
                action: "export_state".to_owned(),
                snapshot_tree: None,
                markdown: Some(json),
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: 0,
                error: None,
            },
            Err(e) => error_response("export_state", e.to_string()),
        },
        WorkerAction::ImportState { state_json } => match session.import_state_json(&state_json) {
            Ok(()) => WorkerResponse {
                status: 200,
                ok: true,
                action: "import_state".to_owned(),
                snapshot_tree: session.snapshot().ok().map(|s| s.format_tree()),
                markdown: None,
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: 0,
                error: None,
            },
            Err(e) => error_response("import_state", e.to_string()),
        },
        WorkerAction::AriaSnapshot => match session.aria_snapshot() {
            Ok(yaml) => WorkerResponse {
                status: 200,
                ok: true,
                action: "aria_snapshot".to_owned(),
                snapshot_tree: Some(yaml),
                markdown: None,
                meeting_number: None,
                active_speakers: Vec::new(),
                wav_byte_len: 0,
                error: None,
            },
            Err(e) => error_response("aria_snapshot", e.to_string()),
        },
        WorkerAction::ServeMarkdown => {
            let opts = MarkdownRenderOptions {
                include_frontmatter: true,
                include_interactive_refs: true,
                include_accessibility_section: true,
            };
            match session.serve_markdown(&opts) {
                Ok(resp) => WorkerResponse {
                    status: resp.status,
                    ok: true,
                    action: "serve_markdown".to_owned(),
                    snapshot_tree: None,
                    markdown: Some(resp.body),
                    meeting_number: None,
                    active_speakers: Vec::new(),
                    wav_byte_len: 0,
                    error: None,
                },
                Err(e) => error_response("serve_markdown", e.to_string()),
            }
        }
        WorkerAction::BrowshPreview { cols, rows } => {
            let cfg = BrowshConfig {
                cols,
                rows,
                show_chrome: true,
                show_refs: true,
                color_mode: BrowshColorMode::Plain,
            };
            match session.render_browsh_preview(&cfg) {
                Ok(frame) => WorkerResponse {
                    status: 200,
                    ok: true,
                    action: "browsh_preview".to_owned(),
                    snapshot_tree: Some(frame.render(BrowshColorMode::Plain)),
                    markdown: None,
                    meeting_number: None,
                    active_speakers: Vec::new(),
                    wav_byte_len: 0,
                    error: None,
                },
                Err(e) => error_response("browsh_preview", e.to_string()),
            }
        }
        WorkerAction::LeaveZoom => {
            match ZoomMeetingConnector::leave_meeting_and_verify_cleanup(session) {
                Ok(cleanup) => WorkerResponse {
                    status: 200,
                    ok: cleanup.session_closed && cleanup.audio_hub_cleared,
                    action: "leave_zoom".to_owned(),
                    snapshot_tree: None,
                    markdown: Some(format!(
                        "left={} closed={} stopped={}",
                        cleanup.left_meeting, cleanup.session_closed, cleanup.audio_hub_cleared
                    )),
                    meeting_number: None,
                    active_speakers: Vec::new(),
                    wav_byte_len: 0,
                    error: None,
                },
                Err(e) => error_response("leave_zoom", e.to_string()),
            }
        }
        WorkerAction::AudioStats => match session.audio_stats() {
            Ok(stats) => WorkerResponse {
                status: 200,
                ok: true,
                action: "audio_stats".to_owned(),
                snapshot_tree: None,
                markdown: None,
                meeting_number: None,
                active_speakers: stats
                    .into_iter()
                    .filter(|p| p.speaking)
                    .map(|p| p.display_name)
                    .collect(),
                wav_byte_len: session.export_mixed_wav().map_or(0, |w| w.len()),
                error: None,
            },
            Err(e) => error_response("audio_stats", e.to_string()),
        },
    }
}

fn error_response(action: &str, err: String) -> WorkerResponse {
    WorkerResponse {
        status: 400,
        ok: false,
        action: action.to_owned(),
        snapshot_tree: None,
        markdown: None,
        meeting_number: None,
        active_speakers: Vec::new(),
        wav_byte_len: 0,
        error: Some(err),
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}
