use alloc::string::String;

pub type Result<T> = core::result::Result<T, Error>;

/// Errors triggered during SCTP association operation
#[derive(Debug, Eq, Clone, PartialEq)]
#[non_exhaustive]
pub enum Error {
    ErrChunkHeaderTooSmall,
    ErrChunkHeaderNotEnoughSpace,
    ErrChunkHeaderPaddingNonZero,
    ErrChunkHeaderInvalidLength,

    ErrChunkTypeNotAbort,
    ErrBuildAbortChunkFailed,
    ErrChunkTypeNotCookieAck,
    ErrChunkTypeNotCookieEcho,
    ErrChunkTypeNotCt,
    ErrBuildErrorChunkFailed,
    ErrMarshalStreamFailed,
    ErrChunkTooShort,
    ErrChunkTypeNotForwardTsn,
    ErrChunkTypeNotHeartbeat,
    ErrChunkTypeNotHeartbeatAck,
    ErrHeartbeatNotLongEnoughInfo,
    ErrParseParamTypeFailed,
    ErrHeartbeatParam,
    ErrHeartbeatChunkUnmarshal,
    ErrUnimplemented,
    ErrHeartbeatAckParams,
    ErrHeartbeatAckNotHeartbeatInfo,
    ErrHeartbeatAckMarshalParam,

    ErrErrorCauseTooSmall,

    ErrParamTypeUnhandled { typ: u16 },

    ErrParamTypeUnexpected,

    ErrParamHeaderTooShort,
    ErrParamHeaderSelfReportedLengthShorter,
    ErrParamHeaderSelfReportedLengthLonger,
    ErrParamHeaderParseFailed,

    ErrParamPacketTooShort,
    ErrSsnResetRequestParamTooShort,
    ErrSsnResetRequestParamInvalidLength,
    ErrReconfigRespParamTooShort,
    ErrSupportedAddressTypesParamInvalidLength,
    ErrInvalidAlgorithmType,

    ErrInitChunkParseParamTypeFailed,
    ErrInitChunkUnmarshalParam,
    ErrInitAckMarshalParam,

    ErrChunkTypeNotTypeInit,
    ErrChunkValueNotLongEnough,
    ErrChunkTypeInitFlagZero,
    ErrChunkTypeInitUnmarshalFailed,
    ErrChunkTypeInitMarshalFailed,
    ErrChunkTypeInitInitiateTagZero,
    ErrInitInboundStreamRequestZero,
    ErrInitOutboundStreamRequestZero,
    ErrInitAdvertisedReceiver1500,

    ErrChunkPayloadSmall,
    ErrChunkTypeNotPayloadData,
    ErrChunkTypeNotReconfig,
    ErrChunkReconfigInvalidParamA,
    ErrChunkReconfigInvalidParamCombination,

    ErrChunkParseParamTypeFailed,
    ErrChunkMarshalParamAReconfigFailed,
    ErrChunkMarshalParamBReconfigFailed,

    ErrChunkTypeNotSack,
    ErrSackSizeNotLargeEnoughInfo,

    ErrInvalidChunkSize,
    ErrChunkTypeNotShutdown,

    ErrChunkTypeNotShutdownAck,
    ErrChunkTypeNotShutdownComplete,

    ErrPacketRawTooSmall,
    ErrParseSctpChunkNotEnoughData,
    ErrUnmarshalUnknownChunkType,
    ErrChecksumMismatch,

    ErrUnexpectedChuckPoppedUnordered,
    ErrUnexpectedChuckPoppedOrdered,
    ErrUnexpectedQState,
    ErrReceiveBufferExhausted,
    ErrTryAgain,

    ErrAbortChunk(String),
    ErrShutdownNonEstablished,
    ErrAssociationClosedBeforeConn,
    ErrAssociationInitFailed,
    ErrAssociationHandshakeClosed,
    ErrSilentlyDiscard,
    ErrInitNotStoredToSend,
    ErrCookieEchoNotStoredToSend,
    ErrSctpPacketSourcePortZero,
    ErrSctpPacketDestinationPortZero,
    ErrInitChunkBundled,
    ErrInitChunkVerifyTagNotZero,
    ErrHandleInitState,
    ErrInitAckNoCookie,
    ErrStreamAlreadyExist,
    ErrStreamResetPending,
    ErrStreamCreateFailed,
    ErrInflightQueueTsnPop,
    ErrTsnRequestNotExist,
    ErrResetPacketInStateNotExist,
    ErrParameterType,
    ErrPayloadDataStateNotExist,
    ErrChunkTypeUnhandled,
    ErrHandshakeInitAck,
    ErrHandshakeCookieEcho,

    ErrOutboundPacketTooLarge,
    ErrInboundPacketTooLarge,
    ErrStreamClosed,
    ErrStreamNotExisted,
    ErrShortBuffer,
    ErrEof,
    ErrInvalidSystemTime,
    ErrNetConnRead,
    ErrMaxDataChannelID,

    Other(String),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ErrChunkHeaderTooSmall => write!(f, "raw is too small for a SCTP chunk"),
            Self::ErrChunkHeaderNotEnoughSpace => write!(
                f,
                "not enough data left in SCTP packet to satisfy requested length"
            ),
            Self::ErrChunkHeaderPaddingNonZero => write!(f, "chunk PADDING is non-zero at offset"),
            Self::ErrChunkHeaderInvalidLength => write!(f, "chunk has invalid length"),
            Self::ErrChunkTypeNotAbort => write!(f, "ChunkType is not of type ABORT"),
            Self::ErrBuildAbortChunkFailed => write!(f, "failed build Abort Chunk"),
            Self::ErrChunkTypeNotCookieAck => write!(f, "ChunkType is not of type COOKIEACK"),
            Self::ErrChunkTypeNotCookieEcho => write!(f, "ChunkType is not of type COOKIEECHO"),
            Self::ErrChunkTypeNotCt => write!(f, "ChunkType is not of type ctError"),
            Self::ErrBuildErrorChunkFailed => write!(f, "failed build Error Chunk"),
            Self::ErrMarshalStreamFailed => write!(f, "failed to marshal stream"),
            Self::ErrChunkTooShort => write!(f, "chunk too short"),
            Self::ErrChunkTypeNotForwardTsn => write!(f, "ChunkType is not of type ForwardTsn"),
            Self::ErrChunkTypeNotHeartbeat => write!(f, "ChunkType is not of type HEARTBEAT"),
            Self::ErrChunkTypeNotHeartbeatAck => write!(f, "ChunkType is not of type HEARTBEATACK"),
            Self::ErrHeartbeatNotLongEnoughInfo => {
                write!(f, "heartbeat is not long enough to contain Heartbeat Info")
            }
            Self::ErrParseParamTypeFailed => write!(f, "failed to parse param type"),
            Self::ErrHeartbeatParam => write!(f, "heartbeat should only have HEARTBEAT param"),
            Self::ErrHeartbeatChunkUnmarshal => {
                write!(f, "failed unmarshalling param in Heartbeat Chunk")
            }
            Self::ErrUnimplemented => write!(f, "unimplemented"),
            Self::ErrHeartbeatAckParams => write!(f, "heartbeat Ack must have one param"),
            Self::ErrHeartbeatAckNotHeartbeatInfo => write!(
                f,
                "heartbeat Ack must have one param, and it should be a HeartbeatInfo"
            ),
            Self::ErrHeartbeatAckMarshalParam => {
                write!(f, "unable to marshal parameter for Heartbeat Ack")
            }
            Self::ErrErrorCauseTooSmall => write!(f, "raw is too small for error cause"),
            Self::ErrParamTypeUnhandled { typ } => write!(f, "unhandled ParamType: {typ}"),
            Self::ErrParamTypeUnexpected => write!(f, "unexpected ParamType"),
            Self::ErrParamHeaderTooShort => write!(f, "param header too short"),
            Self::ErrParamHeaderSelfReportedLengthShorter => write!(
                f,
                "param self reported length is shorter than header length"
            ),
            Self::ErrParamHeaderSelfReportedLengthLonger => {
                write!(f, "param self reported length is longer than header length")
            }
            Self::ErrParamHeaderParseFailed => write!(f, "failed to parse param type"),
            Self::ErrParamPacketTooShort => write!(f, "packet to short"),
            Self::ErrSsnResetRequestParamTooShort => {
                write!(f, "outgoing SSN reset request parameter too short")
            }
            Self::ErrSsnResetRequestParamInvalidLength => write!(
                f,
                "outgoing SSN reset request parameter has an invalid length"
            ),
            Self::ErrReconfigRespParamTooShort => {
                write!(f, "reconfig response parameter too short")
            }
            Self::ErrSupportedAddressTypesParamInvalidLength => {
                write!(f, "supported address types parameter has an invalid length")
            }
            Self::ErrInvalidAlgorithmType => write!(f, "invalid algorithm type"),
            Self::ErrInitChunkParseParamTypeFailed => write!(f, "failed to parse param type"),
            Self::ErrInitChunkUnmarshalParam => {
                write!(f, "failed unmarshalling param in Init Chunk")
            }
            Self::ErrInitAckMarshalParam => {
                write!(f, "unable to marshal parameter for INIT/INITACK")
            }
            Self::ErrChunkTypeNotTypeInit => write!(f, "ChunkType is not of type INIT"),
            Self::ErrChunkValueNotLongEnough => write!(
                f,
                "chunk Value isn't long enough for mandatory parameters exp"
            ),
            Self::ErrChunkTypeInitFlagZero => {
                write!(f, "ChunkType of type INIT flags must be all 0")
            }
            Self::ErrChunkTypeInitUnmarshalFailed => write!(f, "failed to unmarshal INIT body"),
            Self::ErrChunkTypeInitMarshalFailed => write!(f, "failed marshaling INIT common data"),
            Self::ErrChunkTypeInitInitiateTagZero => {
                write!(f, "ChunkType of type INIT ACK InitiateTag must not be 0")
            }
            Self::ErrInitInboundStreamRequestZero => {
                write!(f, "INIT ACK inbound stream request must be > 0")
            }
            Self::ErrInitOutboundStreamRequestZero => {
                write!(f, "INIT ACK outbound stream request must be > 0")
            }
            Self::ErrInitAdvertisedReceiver1500 => write!(
                f,
                "INIT ACK Advertised Receiver Window Credit (a_rwnd) must be >= 1500"
            ),
            Self::ErrChunkPayloadSmall => write!(f, "packet is smaller than the header size"),
            Self::ErrChunkTypeNotPayloadData => write!(f, "ChunkType is not of type PayloadData"),
            Self::ErrChunkTypeNotReconfig => write!(f, "ChunkType is not of type Reconfig"),
            Self::ErrChunkReconfigInvalidParamA => write!(f, "ChunkReconfig has invalid ParamA"),
            Self::ErrChunkReconfigInvalidParamCombination => {
                write!(f, "ChunkReconfig has an unsupported parameter combination")
            }
            Self::ErrChunkParseParamTypeFailed => write!(f, "failed to parse param type"),
            Self::ErrChunkMarshalParamAReconfigFailed => {
                write!(f, "unable to marshal parameter A for reconfig")
            }
            Self::ErrChunkMarshalParamBReconfigFailed => {
                write!(f, "unable to marshal parameter B for reconfig")
            }
            Self::ErrChunkTypeNotSack => write!(f, "ChunkType is not of type SACK"),
            Self::ErrSackSizeNotLargeEnoughInfo => {
                write!(f, "SACK Chunk size is not large enough to contain header")
            }
            Self::ErrInvalidChunkSize => write!(f, "invalid chunk size"),
            Self::ErrChunkTypeNotShutdown => write!(f, "ChunkType is not of type SHUTDOWN"),
            Self::ErrChunkTypeNotShutdownAck => write!(f, "ChunkType is not of type SHUTDOWN-ACK"),
            Self::ErrChunkTypeNotShutdownComplete => {
                write!(f, "ChunkType is not of type SHUTDOWN-COMPLETE")
            }
            Self::ErrPacketRawTooSmall => write!(
                f,
                "raw is smaller than the minimum length for a SCTP packet"
            ),
            Self::ErrParseSctpChunkNotEnoughData => write!(
                f,
                "unable to parse SCTP chunk, not enough data for complete header"
            ),
            Self::ErrUnmarshalUnknownChunkType => {
                write!(f, "failed to unmarshal, contains unknown chunk type")
            }
            Self::ErrChecksumMismatch => write!(f, "checksum mismatch theirs"),
            Self::ErrUnexpectedChuckPoppedUnordered => {
                write!(f, "unexpected chunk popped (unordered)")
            }
            Self::ErrUnexpectedChuckPoppedOrdered => write!(f, "unexpected chunk popped (ordered)"),
            Self::ErrUnexpectedQState => write!(f, "unexpected q state (should've been selected)"),
            Self::ErrReceiveBufferExhausted => {
                write!(f, "receive buffer exhausted during message reassembly")
            }
            Self::ErrTryAgain => write!(f, "try again"),
            Self::ErrAbortChunk(value) => {
                write!(f, "abort chunk, with following errors: {0}", value)
            }
            Self::ErrShutdownNonEstablished => {
                write!(f, "shutdown called in non-Established state")
            }
            Self::ErrAssociationClosedBeforeConn => {
                write!(f, "association closed before connecting")
            }
            Self::ErrAssociationInitFailed => write!(f, "association init failed"),
            Self::ErrAssociationHandshakeClosed => write!(f, "association handshake closed"),
            Self::ErrSilentlyDiscard => write!(f, "silently discard"),
            Self::ErrInitNotStoredToSend => write!(f, "the init not stored to send"),
            Self::ErrCookieEchoNotStoredToSend => write!(f, "cookieEcho not stored to send"),
            Self::ErrSctpPacketSourcePortZero => {
                write!(f, "sctp packet must not have a source port of 0")
            }
            Self::ErrSctpPacketDestinationPortZero => {
                write!(f, "sctp packet must not have a destination port of 0")
            }
            Self::ErrInitChunkBundled => {
                write!(f, "init chunk must not be bundled with any other chunk")
            }
            Self::ErrInitChunkVerifyTagNotZero => write!(
                f,
                "init chunk expects a verification tag of 0 on the packet when out-of-the-blue"
            ),
            Self::ErrHandleInitState => write!(f, "todo: handle Init when in state"),
            Self::ErrInitAckNoCookie => write!(f, "no cookie in InitAck"),
            Self::ErrStreamAlreadyExist => {
                write!(f, "there already exists a stream with identifier")
            }
            Self::ErrStreamResetPending => write!(
                f,
                "stream ID has a pending RE-CONFIG and cannot be reused yet"
            ),
            Self::ErrStreamCreateFailed => write!(f, "Failed to create a stream with identifier"),
            Self::ErrInflightQueueTsnPop => {
                write!(f, "unable to be popped from inflight queue TSN")
            }
            Self::ErrTsnRequestNotExist => write!(f, "requested non-existent TSN"),
            Self::ErrResetPacketInStateNotExist => {
                write!(f, "sending reset packet in non-Established state")
            }
            Self::ErrParameterType => write!(f, "unexpected parameter type"),
            Self::ErrPayloadDataStateNotExist => {
                write!(f, "sending payload data in non-Established state")
            }
            Self::ErrChunkTypeUnhandled => write!(f, "unhandled chunk type"),
            Self::ErrHandshakeInitAck => write!(f, "handshake failed (INIT ACK)"),
            Self::ErrHandshakeCookieEcho => write!(f, "handshake failed (COOKIE ECHO)"),
            Self::ErrOutboundPacketTooLarge => {
                write!(f, "outbound packet larger than maximum message size")
            }
            Self::ErrInboundPacketTooLarge => {
                write!(f, "inbound packet larger than maximum message size")
            }
            Self::ErrStreamClosed => write!(f, "Stream closed"),
            Self::ErrStreamNotExisted => write!(f, "Stream not existed"),
            Self::ErrShortBuffer => write!(f, "Short buffer to be filled"),
            Self::ErrEof => write!(f, "Io EOF"),
            Self::ErrInvalidSystemTime => write!(f, "Invalid SystemTime"),
            Self::ErrNetConnRead => write!(f, "Net Conn read error"),
            Self::ErrMaxDataChannelID => write!(f, "Max Data Channel ID"),
            Self::Other(value) => write!(f, "{0}", value),
        }
    }
}
impl core::error::Error for Error {}
