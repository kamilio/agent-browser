pub mod challenges;
pub mod cli;
pub mod cloudflare;
pub mod command_runner;
pub mod complex_apps;
pub mod playwright;
pub mod session;
pub mod trace_review;
pub mod upload;
pub mod web_control;
pub mod zoom;

pub use agent_browser_browsh::{
    BrowshCell, BrowshColorMode, BrowshConfig, BrowshFrame, BrowshHotspot, render_browsh_preview,
};
pub use agent_browser_layout::{MarkdownHttpResponse, MarkdownRenderOptions};
pub use challenges::{
    BrowserChallengeDiagnostic, BrowserChallengeInput, classify_browser_challenge,
    detect_browser_challenge_structure,
};
pub use cli::{Invocation, OptionValue, parse_invocation};
pub use cloudflare::{WorkerAction, WorkerResponse, execute_worker_action};
pub use command_runner::{CommandRunner, playwright_cli_help_text};
pub use complex_apps::{
    LiveUnrestrictedAppsServer, analytics_notebook_html, api_client_studio_html,
    calendar_scheduler_html, chatgpt_logged_out_html, cloud_terminal_ops_html, crm_pipeline_html,
    diagram_mermaid_studio_html, docs_wiki_html, figma_vector_canvas_html, github_pr_review_html,
    grafana_observability_html, music_daw_studio_html, office_workspace_html,
    sql_analytics_studio_html, webmail_suite_html,
};
pub use playwright::{
    PlaywrightAPIRequestContext, PlaywrightAPIResponse, PlaywrightAttributionTriggerInfo,
    PlaywrightAudioSinkSelectionInfo, PlaywrightAudioWorkletProcessorInfo,
    PlaywrightBackgroundFetchState, PlaywrightBfCacheReasonInfo, PlaywrightBluetoothDeviceInfo,
    PlaywrightBluetoothGattNotifyInfo, PlaywrightBluetoothLeAdvInfo, PlaywrightBrowser,
    PlaywrightBrowserContext, PlaywrightBrowserType, PlaywrightCapturedMouseInfo, PlaywrightClock,
    PlaywrightCloseWatcherState, PlaywrightCompressionDictionaryInfo,
    PlaywrightCompressionStreamStats, PlaywrightComputePressureRecord, PlaywrightConsoleMessage,
    PlaywrightContactEntry, PlaywrightContentIndexEntry, PlaywrightContentVisibilityInfo,
    PlaywrightCookie, PlaywrightCookieStoreEntry, PlaywrightCssAnchorPositionInfo,
    PlaywrightCssFontFeatureInfo, PlaywrightCssHighlightInfo, PlaywrightDetectedBarcodeInfo,
    PlaywrightDevicePostureState, PlaywrightDigitalCredentialMdlInfo, PlaywrightDigitalGoodsItem,
    PlaywrightDirectSocketInfo, PlaywrightDirectoryHandleInfo, PlaywrightDocPictureInPictureInfo,
    PlaywrightDocumentPipState, PlaywrightDocumentTimelineInfo, PlaywrightEditContextState,
    PlaywrightEyeDropperSelection, PlaywrightFedCmCredentialInfo, PlaywrightFencedFrameUrnInfo,
    PlaywrightFileSystemObserverRecord, PlaywrightFrameLocator, PlaywrightGamepadHapticInfo,
    PlaywrightHarEntry, PlaywrightHidDeviceInfo, PlaywrightHoudiniPropertyInfo,
    PlaywrightIdleDetectorState, PlaywrightImeCharacterBoundsInfo, PlaywrightKeyboard,
    PlaywrightKeyboardLayoutMapInfo, PlaywrightKeyboardMapEntry, PlaywrightLaunchQueueState,
    PlaywrightLoAfTimingEntry, PlaywrightLocalFontInfo, PlaywrightLocator,
    PlaywrightMediaCapabilitiesHdrInfo, PlaywrightMediaSessionState, PlaywrightMidiDeviceInfo,
    PlaywrightMouse, PlaywrightNavigationPreloadState, PlaywrightNfcRecordInfo,
    PlaywrightOnDeviceSummarizerInfo, PlaywrightOnDeviceTranslatorInfo, PlaywrightPage,
    PlaywrightPaymentHandlerInfo, PlaywrightPerformanceLongTaskInfo, PlaywrightPeriodicSyncInfo,
    PlaywrightPointerRawUpdateInfo, PlaywrightPresentationInfo, PlaywrightPrioritizedTaskState,
    PlaywrightProtectedAudienceAuctionInfo, PlaywrightRemotePlaybackTargetInfo,
    PlaywrightReportingObserverEntry, PlaywrightResourceBlockingInfo,
    PlaywrightResourceTimingServerInfo, PlaywrightResponseExpect, PlaywrightResponseNotExpect,
    PlaywrightRoleOptions, PlaywrightRtcDtlsTransportInfo, PlaywrightRtcIceCandidatePairStats,
    PlaywrightRtcInsertableTransformInfo, PlaywrightRtcSctpTransportInfo, PlaywrightRtcSessionInfo,
    PlaywrightSFrameEpochState, PlaywrightSanitizerPolicyState, PlaywrightScreenOrientationInfo,
    PlaywrightScrollTimelineState, PlaywrightSelectors, PlaywrightSerialModemLineInfo,
    PlaywrightSerialPortInfo, PlaywrightSharedStorageWorkletInfo, PlaywrightSmartCardApduInfo,
    PlaywrightSoftNavigationInfo, PlaywrightSpeculationRulesInfo,
    PlaywrightSpeechRecognitionResult, PlaywrightStorageAccessHandleInfo,
    PlaywrightStorageBucketInfo, PlaywrightTouchscreen, PlaywrightTraceEvent, PlaywrightTracing,
    PlaywrightTrustedTypesPolicyInfo, PlaywrightUrlPatternMatchInfo,
    PlaywrightVibrationPatternInfo, PlaywrightVideo, PlaywrightViewTransitionRuleState,
    PlaywrightViewportSegmentsInfo, PlaywrightVirtualKeyboardGeometry,
    PlaywrightWebCodecConfigInfo, PlaywrightWebGpuComputeInfo, PlaywrightWebGpuSubgroupInfo,
    PlaywrightWebHidFeatureReportInfo, PlaywrightWebLockInfo, PlaywrightWebNnGraphInfo,
    PlaywrightWebOtpCredentialInfo, PlaywrightWebSocket, PlaywrightWebTransportDatagramStats,
    PlaywrightWebTransportSessionInfo, PlaywrightWebUsbTransferInfo,
    PlaywrightWebXrDepthSensingInfo, PlaywrightWebXrHandPoseInfo, PlaywrightWebXrHitAnchorInfo,
    PlaywrightWebXrLightProbeInfo, PlaywrightWindowControlsOverlayInfo, PlaywrightWorker,
    PlaywrightWtStreamCreditInfo,
};
pub use session::{BrowserSession, BrowserStateSnapshot, MultiTabBrowser};
pub use web_control::{
    CookieExportEntry, CookiePromptState, DownloadEntry, LiveWebControlServer, PasskeyRelayState,
    RenderedBrowserFrame, SessionControlState, ViewportHotspot, WatchableBrowserClient,
    WatchableBrowserSession, WatchableRemoteSession, WatchableTab,
    render_watchable_browser_ui_html,
};
pub use zoom::{
    LiveZoomServer, Zoom3dLutCalibratorState, Zoom6gSdiUhdMultiplexState,
    Zoom12gSdiEyeEqualizerState, ZoomAcousticRoomProfile, ZoomAdmissionState,
    ZoomAes10MadiAudioBridgeState, ZoomAes67RavennaSdpState, ZoomAiCompanionActionItem,
    ZoomAoipDanteClockState, ZoomAtscA85DialnormState, ZoomAttendanceReport,
    ZoomBinauralSpatialAudioState, ZoomBreakoutBroadcast, ZoomBroadcastAncInserterState,
    ZoomCalendarInvitee, ZoomChatMessage, ZoomCleanupReport, ZoomCloudRecordingStatus,
    ZoomCustomVocabularyReport, ZoomDanteDomainIgmpState, ZoomDlpComplianceReport,
    ZoomDolbyVisionIctcpTrimState, ZoomDvbs2xSatelliteUplinkState, ZoomE2eeSecurityState,
    ZoomEvsSipTrunkTranscoderState, ZoomGenlockTriLevelSyncState, ZoomH266VvcEncoderState,
    ZoomHdrColorPipelineState, ZoomInterpretationState, ZoomIpmxHdcpEdidGatewayState,
    ZoomIsoStemRecordingState, ZoomJoinReport, ZoomLegalHoldArchiveReceipt, ZoomLivestreamState,
    ZoomLlDashCmafPackagerState, ZoomLoudnessMasteringReport, ZoomMeetingConnector,
    ZoomMeetingRoute, ZoomMeetingSummary, ZoomMpeFecGatewayState, ZoomNdiHx3TallyBridgeState,
    ZoomNdiMatrixRouteState, ZoomNmosRegistryRouteState, ZoomObservationReason,
    ZoomOpusDredNeuralPlcState, ZoomParticipantReaction, ZoomParticipantWavTrack,
    ZoomPollSubmission, ZoomPtzCameraPresetState, ZoomQaEntry, ZoomRecordingChapter,
    ZoomRistMainProfileTunnelState, ZoomRosterMember, ZoomRsvpStatus, ZoomScreenShareCapture,
    ZoomSecuritySettings, ZoomSentimentEscalationReport, ZoomSerialAdmMetadataState,
    ZoomSignLanguageTileState, ZoomSmpte337DolbyEGuardBandState, ZoomSmpte2059TlvAnnounceState,
    ZoomSmpte2067ImfCplState, ZoomSmpte2094Hdr10PlusState, ZoomSpeakerObserver,
    ZoomSpeechCadenceReport, ZoomSrtContributionLinkState, ZoomSt2022HbrmtEncapsulatorState,
    ZoomSt2022SeamlessProtectionState, ZoomSt2059WordClockCrossLockState, ZoomSt2110Aes3Am824State,
    ZoomSt2110AncillaryRtpState, ZoomSt2110JpegXsStreamState, ZoomSt2110MultiLinkUhdState,
    ZoomSt2110SrdRowPackerState, ZoomSt2110TtmlSubtitleFlowState, ZoomSt2110VrxTrafficShaperState,
    ZoomStudioEffectsState, ZoomSvcSimulcastLadderState, ZoomTalkTimeAnalytics,
    ZoomTrackAudioSidecar, ZoomTranslatedCaption, ZoomVideoLayoutState, ZoomWebinarBackstageState,
    ZoomWhiteboardStroke, compare_attendance_with_calendar, parse_zoom_meeting_url,
};

pub use agent_browser_layout::{SourceIndexSearchDocument, SourceIndexSearchResult};
pub use trace_review::{
    SessionTraceRecorder, TraceFrameDescription, TraceFrameRecord, TraceSnapshotDiff,
    describe_trace_frame, diff_aria_snapshots,
};

pub use agent_browser_layout::{
    CodeSourceAttribute, CodeSourceBlock, CodeSourceRange, CollapsedBorderStyle,
    CollapsedTableBorderCandidate, CollapsedTableBorderKind, extract_code_source_contexts,
    resolve_collapsed_table_border, validate_json_source_pointer,
};
pub use upload::{
    MAX_UPLOAD_CHUNK_BYTES, UploadCommitResult, UploadFileSpec, UploadTransferInfo,
    UploadTransferManager,
};

pub use agent_browser_dom::{
    CalendarValidityState, ReactStreamingReport, evaluate_calendar_validity,
    reconstruct_react_streams,
};
pub use agent_browser_layout::{
    TextLineDiscovery, TextLineTarget, discover_text_lines, extract_text_line_range,
};

pub use agent_browser_layout::{
    CornerRadii, CssContentValue, CssDiagnosticCollector, CssDiagnosticSample,
    CssDiagnosticSnapshot, parse_border_radius, parse_css_content,
};

pub use agent_browser_layout::{
    CssImportRule, TableColumnContribution, TableColumnSizing, TableSlotCell, TableSlotCellInput,
    TableSlotPlacement, compute_table_column_sizing, parse_css_imports, place_table_slots,
};

pub use agent_browser_layout::{
    StyleSelectorCache, TableRowCellSizing, TableRowContribution, TableRowSizing,
    TableVerticalAlign, compute_table_row_sizing, resolve_custom_properties_with_cycle_detection,
};

pub use agent_browser_layout::{
    BlockAlignmentOverflow, BlockAlignmentPosition, BlockContentAlignment, BlockWidthInput,
    BlockWidthResolution, ListStyleSpec, OutlineSpec, block_content_alignment_offset,
    format_list_item_marker, parse_css_list_style, parse_css_outline_from_properties,
    resolve_block_content_alignment, resolve_block_width,
};

pub use agent_browser_layout::{
    TextIndentSpec, canonical_css_property, parse_css_text_indent, unicode_titlecase_mapping,
};

pub use agent_browser_dom::{
    ControlLengthValidity, effective_button_type, evaluate_control_length_validity,
    inherited_aria_disabled, is_submit_button,
};
pub use agent_browser_layout::hit_test_control_caret_offset;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactChunk {
    pub id: String,
    pub offset: usize,
    pub bytes: usize,
    pub total_bytes: usize,
    pub eof: bool,
    pub encoding: String,
    pub data_base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureArtifactEntry {
    pub id: String,
    pub owner: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

/// Bounded capture artifact store (`image/png`, `application/pdf`, `application/json` traces)
/// with chunked base64 readout and per-owner cleanup, mirroring `src/capture-artifacts.ts`.
#[derive(Clone, Debug, Default)]
pub struct CaptureArtifactStore {
    entries: std::collections::BTreeMap<String, CaptureArtifactEntry>,
    retained_bytes: usize,
    sequence: usize,
}

impl CaptureArtifactStore {
    pub const MAX_ARTIFACTS: usize = 8;
    pub const MAX_BYTES: usize = 33_554_432;
    pub const MAX_CHUNK_BYTES: usize = 65_536;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn store_artifact(
        &mut self,
        owner: &str,
        media_type: &str,
        bytes: Vec<u8>,
    ) -> Result<String, String> {
        if bytes.is_empty()
            || self.entries.len() >= Self::MAX_ARTIFACTS
            || self.retained_bytes + bytes.len() > Self::MAX_BYTES
        {
            return Err("Capture artifact storage limit exceeded".to_owned());
        }
        self.sequence += 1;
        let id = format!("artifact-{}", self.sequence);
        self.retained_bytes += bytes.len();
        self.entries.insert(
            id.clone(),
            CaptureArtifactEntry {
                id: id.clone(),
                owner: owner.to_owned(),
                media_type: media_type.to_owned(),
                bytes,
            },
        );
        Ok(id)
    }

    pub fn read_chunk(
        &self,
        id: &str,
        offset: usize,
        max_bytes: usize,
    ) -> Result<ArtifactChunk, String> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| format!("Unknown capture artifact: {id}"))?;
        let limit = max_bytes.clamp(1, Self::MAX_CHUNK_BYTES);
        if offset > entry.bytes.len() {
            return Err("Artifact chunk offset out of bounds".to_owned());
        }
        let end = (offset + limit).min(entry.bytes.len());
        let slice = &entry.bytes[offset..end];
        Ok(ArtifactChunk {
            id: entry.id.clone(),
            offset,
            bytes: slice.len(),
            total_bytes: entry.bytes.len(),
            eof: end >= entry.bytes.len(),
            encoding: "base64".to_owned(),
            data_base64: encode_base64_bytes(slice),
        })
    }

    pub fn delete_owner_artifacts(&mut self, owner: &str) -> usize {
        let to_remove: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.owner == owner)
            .map(|(k, _)| k.clone())
            .collect();
        let count = to_remove.len();
        for k in to_remove {
            if let Some(removed) = self.entries.remove(&k) {
                self.retained_bytes = self.retained_bytes.saturating_sub(removed.bytes.len());
            }
        }
        count
    }
}

fn encode_base64_bytes(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub use complex_apps::{
    run_live_tcp_compute_pressure_thermal_governor_app, run_live_tcp_eyedropper_color_grading_app,
    run_live_tcp_filesystem_observer_watch_folder_app,
    run_live_tcp_idle_detector_operator_console_app, run_live_tcp_webbluetooth_tally_light_app,
    run_live_tcp_webgpu_compute_shader_app, run_live_tcp_webhid_stream_deck_app,
    run_live_tcp_webnfc_studio_badge_app, run_live_tcp_webserial_ptz_visca_app,
    run_live_tcp_webusb_capture_card_app, run_live_tcp_zoom_bcp002_grouping_tag_app,
    run_live_tcp_zoom_bcp003_secure_tls_app, run_live_tcp_zoom_bcp004_receiver_capabilities_app,
    run_live_tcp_zoom_bcp005_edid_display_app, run_live_tcp_zoom_is09_system_parameters_app,
    run_live_tcp_zoom_is10_authorization_oauth_app, run_live_tcp_zoom_is11_sink_metadata_app,
    run_live_tcp_zoom_is12_ncp_device_control_app, run_live_tcp_zoom_is13_annotate_overlay_app,
    run_live_tcp_zoom_is14_configuration_backup_app, serve_and_capture_complex_app,
};
pub use playwright::{
    ComputePressureRecord, EyeDropperSrgbSample, FileSystemChangeRecord, IdleDetectorStateSnapshot,
    LiveEyeDropperColorSamplerController, LiveFileSystemObserverController,
    LiveIdleDetectorPresenceController, LivePressureObserverComputeController,
    LiveWebBluetoothGattController, LiveWebGpuComputePipelineController,
    LiveWebHidDeviceController, LiveWebNfcNdefController, LiveWebSerialPortController,
    LiveWebUsbTransferController, WebBluetoothCharacteristicValue, WebGpuComputeDispatchResult,
    WebHidInputReport, WebNfcNdefRecord, WebSerialFrame, WebUsbIsochronousPacket,
};
pub use zoom::{
    ZoomBcp002GroupingTagController, ZoomBcp002NaturalGroupingTag,
    ZoomBcp003MutualTlsCertificateStatus, ZoomBcp003SecureTlsCommunicationsController,
    ZoomBcp004ConstraintRuleSet, ZoomBcp004ReceiverCapabilitiesController,
    ZoomBcp005EdidDisplayManagementController, ZoomBcp005EdidMonitorTiming,
    ZoomIs09GlobalParameterEnvelope, ZoomIs09SystemParametersController,
    ZoomIs10AuthorizationOAuthController, ZoomIs10JwtTokenTicket, ZoomIs11SinkCapabilityMatrix,
    ZoomIs11SinkMetadataProcessingController, ZoomIs12NcpCommandFrame,
    ZoomIs12NcpDeviceControlController, ZoomIs13AnnotateOverlayController,
    ZoomIs13GraphicAnnotationLayer, ZoomIs14ConfigurationBackupController,
    ZoomIs14StateSnapshotArchive,
};

pub use complex_apps::{
    run_live_tcp_compression_stream_archive_packager_app,
    run_live_tcp_css_custom_highlight_script_editor_app,
    run_live_tcp_gamepad_jib_crane_controller_app, run_live_tcp_sanitizer_api_newsroom_cms_app,
    run_live_tcp_scheduler_posttask_frame_orchestrator_app,
    run_live_tcp_speech_recognition_live_captioner_app, run_live_tcp_speech_synthesis_prompter_app,
    run_live_tcp_urlpattern_edge_router_console_app, run_live_tcp_webmidi_daw_control_surface_app,
    run_live_tcp_webxr_virtual_production_stage_app, run_live_tcp_zoom_bcp006_network_topology_app,
    run_live_tcp_zoom_bcp007_tally_synchronizer_app, run_live_tcp_zoom_bcp008_facility_health_app,
    run_live_tcp_zoom_info002_security_audit_app, run_live_tcp_zoom_info003_event_routing_app,
    run_live_tcp_zoom_info004_audio_layout_app, run_live_tcp_zoom_info005_sdp_profile_app,
    run_live_tcp_zoom_ms04_timing_model_app, run_live_tcp_zoom_ms05_control_framework_app,
    run_live_tcp_zoom_tr1001_system_environment_app,
};
pub use playwright::{
    CompressionStreamChunkResult, CustomHighlightRangeRecord, GamepadAxisButtonState,
    LiveCompressionStreamCodecController, LiveGamepadHapticActuatorController,
    LiveHighlightCustomRegistryController, LiveSanitizerHtmlPolicyController,
    LiveSchedulerPostTaskController, LiveSpeechRecognitionDictationController,
    LiveSpeechSynthesisUtteranceController, LiveURLPatternRouterController,
    LiveWebMidiAccessController, LiveWebXrSessionImmersiveController,
    PrioritizedTaskExecutionRecord, SanitizerDomFragmentReport,
    SpeechRecognitionTranscriptAlternative, SpeechSynthesisVoiceCue, UrlPatternMatchGroups,
    WebMidiShortMessage, WebXrViewerPoseSnapshot,
};
pub use zoom::{
    ZoomBcp006NetworkTopologyController, ZoomBcp006SpineLeafLinkRecord,
    ZoomBcp007MultiviewerTallyLamp, ZoomBcp007TallyStateSynchronizerController,
    ZoomBcp008FacilityHealthMonitorController, ZoomBcp008NodeTelemetryDigest,
    ZoomInfo002SecurityBestPracticeAuditorController, ZoomInfo002SecurityChecklistItem,
    ZoomInfo003CrosspointRuleMatrix, ZoomInfo003NmosEventRoutingGuideController,
    ZoomInfo004AudioChannelLayoutAdvisorController, ZoomInfo004ImmersiveBedDescriptor,
    ZoomInfo005SdpParameterProfileController, ZoomInfo005St2110FmtpProfile,
    ZoomMs04IdTimingModelController, ZoomMs04TaiClockIdentity,
    ZoomMs05ControlFrameworkArchitectureController, ZoomMs05NcObjectHierarchyNode,
    ZoomTr1001DhcpNmosOption, ZoomTr1001SystemEnvironmentProvisionerController,
};
