use agent_browser_net::ContentSecurityPolicy;

pub const DEFAULT_MAX_WASM_MEMORY_PAGES: u32 = 256; // 16 MiB (256 * 64 KiB)

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaError {
    CspBlocked(String),
    InvalidWasmBinary(String),
    WasmMemoryLimitExceeded {
        requested_pages: u32,
        max_pages: u32,
    },
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CspBlocked(msg) => write!(f, "Media/WASM blocked by CSP: {msg}"),
            Self::InvalidWasmBinary(msg) => write!(f, "CompileError: {msg}"),
            Self::WasmMemoryLimitExceeded {
                requested_pages,
                max_pages,
            } => write!(
                f,
                "RangeError: WebAssembly.Memory requested {requested_pages} pages (max {max_pages})"
            ),
        }
    }
}

impl std::error::Error for MediaError {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WasmModuleMetadata {
    pub initial_memory_pages: u32,
    pub max_memory_pages: Option<u32>,
    pub exported_names: Vec<String>,
}

pub fn check_wasm_allowed(csp: &ContentSecurityPolicy) -> Result<(), MediaError> {
    if csp.allows_wasm_eval() {
        Ok(())
    } else {
        Err(MediaError::CspBlocked(
            "CSP script-src blocked WebAssembly compilation without 'wasm-unsafe-eval'".to_owned(),
        ))
    }
}

pub fn validate_wasm_module(
    bytes: &[u8],
    max_allowed_pages: u32,
) -> Result<WasmModuleMetadata, MediaError> {
    if bytes.len() < 8 {
        return Err(MediaError::InvalidWasmBinary(
            "WASM binary shorter than 8-byte header".to_owned(),
        ));
    }
    if &bytes[0..4] != b"\0asm" {
        return Err(MediaError::InvalidWasmBinary(
            "Invalid WASM magic header".to_owned(),
        ));
    }
    if bytes[4..8] != [1, 0, 0, 0] {
        return Err(MediaError::InvalidWasmBinary(
            "Unsupported WASM version".to_owned(),
        ));
    }

    let mut pos = 8usize;
    let ranks: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 10];
    let mut last_rank = 0u8;
    let mut meta = WasmModuleMetadata::default();

    while pos < bytes.len() {
        let section_id = bytes[pos];
        pos += 1;
        if section_id > 12 {
            return Err(MediaError::InvalidWasmBinary(format!(
                "Invalid WASM section id {section_id}"
            )));
        }
        let rank = ranks[section_id as usize];
        if section_id != 0 && rank <= last_rank {
            return Err(MediaError::InvalidWasmBinary(
                "Out-of-order or duplicate WASM section".to_owned(),
            ));
        }
        if section_id != 0 {
            last_rank = rank;
        }

        let section_len = read_leb128_u32(bytes, &mut pos)? as usize;
        if pos + section_len > bytes.len() {
            return Err(MediaError::InvalidWasmBinary(
                "Truncated WASM section payload".to_owned(),
            ));
        }
        let section_end = pos + section_len;

        // Import section (id = 2): reject reserved metering module collisions
        if section_id == 2 {
            let mut ipos = pos;
            if let Ok(count) = read_leb128_u32(bytes, &mut ipos) {
                for _ in 0..count {
                    let Ok(mod_len) = read_leb128_u32(bytes, &mut ipos) else {
                        break;
                    };
                    let mlen = mod_len as usize;
                    if ipos + mlen > section_end {
                        break;
                    }
                    if let Ok(mod_name) = std::str::from_utf8(&bytes[ipos..ipos + mlen]) {
                        if mod_name == "agent_browser_meter_v1" {
                            return Err(MediaError::InvalidWasmBinary(
                                "Reserved import module agent_browser_meter_v1 is not allowed"
                                    .to_owned(),
                            ));
                        }
                    }
                    ipos += mlen;
                    let Ok(field_len) = read_leb128_u32(bytes, &mut ipos) else {
                        break;
                    };
                    let flen = field_len as usize;
                    if ipos + flen >= section_end {
                        break;
                    }
                    ipos += flen;
                    let kind = bytes[ipos];
                    ipos += 1;
                    match kind {
                        0x00 => {
                            let _ = read_leb128_u32(bytes, &mut ipos);
                        }
                        0x01 => {
                            ipos += 1;
                            if let Ok(flags) = read_leb128_u32(bytes, &mut ipos) {
                                let _ = read_leb128_u32(bytes, &mut ipos);
                                if (flags & 1) != 0 {
                                    let _ = read_leb128_u32(bytes, &mut ipos);
                                }
                            }
                        }
                        0x02 => {
                            if let Ok(flags) = read_leb128_u32(bytes, &mut ipos) {
                                let _ = read_leb128_u32(bytes, &mut ipos);
                                if (flags & 1) != 0 {
                                    let _ = read_leb128_u32(bytes, &mut ipos);
                                }
                            }
                        }
                        0x03 => {
                            ipos += 2;
                        }
                        _ => break,
                    }
                }
            }
        }

        // Memory section (id = 5)
        if section_id == 5 {
            let mut mpos = pos;
            let count = read_leb128_u32(bytes, &mut mpos)?;
            for _ in 0..count {
                let flags = read_leb128_u32(bytes, &mut mpos)?;
                let initial = read_leb128_u32(bytes, &mut mpos)?;
                if initial > max_allowed_pages {
                    return Err(MediaError::WasmMemoryLimitExceeded {
                        requested_pages: initial,
                        max_pages: max_allowed_pages,
                    });
                }
                meta.initial_memory_pages = initial;
                if (flags & 1) != 0 {
                    let maximum = read_leb128_u32(bytes, &mut mpos)?;
                    if maximum > max_allowed_pages {
                        return Err(MediaError::WasmMemoryLimitExceeded {
                            requested_pages: maximum,
                            max_pages: max_allowed_pages,
                        });
                    }
                    meta.max_memory_pages = Some(maximum);
                }
            }
        } else if section_id == 7 {
            // Export section (id = 7)
            let mut epos = pos;
            if let Ok(count) = read_leb128_u32(bytes, &mut epos) {
                for _ in 0..count {
                    let Ok(name_len) = read_leb128_u32(bytes, &mut epos) else {
                        break;
                    };
                    let nlen = name_len as usize;
                    if epos + nlen + 1 > section_end {
                        break;
                    }
                    if let Ok(name) = std::str::from_utf8(&bytes[epos..epos + nlen]) {
                        meta.exported_names.push(name.to_owned());
                    }
                    epos += nlen;
                    epos += 1; // export kind
                    let _ = read_leb128_u32(bytes, &mut epos);
                }
            }
        }

        pos = section_end;
    }

    Ok(meta)
}

fn read_leb128_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, MediaError> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        if *pos >= bytes.len() {
            return Err(MediaError::InvalidWasmBinary(
                "Unexpected EOF in LEB128".to_owned(),
            ));
        }
        let byte = bytes[*pos];
        *pos += 1;
        result |= u32::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(MediaError::InvalidWasmBinary(
        "LEB128 u32 overflow".to_owned(),
    ))
}

/// Runtime host accounting for the `agent_browser_meter_v1` WebAssembly metering ABI
/// (`step`, `enter`, `leave`, `memory_grow`), mirroring `src/wasm-metering.ts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmMeteringHost {
    pub max_steps: u64,
    pub consumed_steps: u64,
    pub max_call_depth: u32,
    pub current_call_depth: u32,
    pub max_memory_pages: u32,
    pub current_memory_pages: u32,
}

impl WasmMeteringHost {
    pub fn new(
        max_steps: u64,
        max_call_depth: u32,
        initial_memory_pages: u32,
        max_memory_pages: u32,
    ) -> Self {
        Self {
            max_steps,
            consumed_steps: 0,
            max_call_depth,
            current_call_depth: 0,
            max_memory_pages,
            current_memory_pages: initial_memory_pages,
        }
    }

    pub fn step(&mut self, ticks: u32) -> Result<(), MediaError> {
        self.consumed_steps = self.consumed_steps.saturating_add(u64::from(ticks));
        if self.consumed_steps > self.max_steps {
            return Err(MediaError::InvalidWasmBinary(
                "WASM step execution budget exceeded".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn enter(&mut self) -> Result<(), MediaError> {
        self.current_call_depth = self.current_call_depth.saturating_add(1);
        if self.current_call_depth > self.max_call_depth {
            return Err(MediaError::InvalidWasmBinary(
                "WASM call stack depth exceeded".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn leave(&mut self) {
        self.current_call_depth = self.current_call_depth.saturating_sub(1);
    }

    pub fn memory_grow(&mut self, delta_pages: u32) -> i32 {
        let Some(next) = self.current_memory_pages.checked_add(delta_pages) else {
            return -1;
        };
        if next > self.max_memory_pages {
            return -1;
        }
        let prev = self.current_memory_pages as i32;
        self.current_memory_pages = next;
        prev
    }
}
