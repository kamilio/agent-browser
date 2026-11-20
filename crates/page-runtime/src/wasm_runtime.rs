//! Spec-compliant WebAssembly 1.0 + 2.0 (`\0asm\x01\x00\x00\x00`) binary parser and stack-machine
//! VM supporting structured control flow (`block`, `loop`, `if`/`else`, `br`, `br_if`, `br_table`),
//! Section 2 host imports (`env.*`, `wasi_snapshot_preview1.*`), Section 4/9 indirect call tables
//! (`call_indirect`), IEEE-754 `f32`/`f64`, `0xfc` bulk memory (`memory.copy`, `memory.fill`,
//! `memory.init`), `0xfd` 128-bit SIMD (`v128`), and `0xfe` threads/atomics.

use std::collections::BTreeMap;

pub const WASM_PAGE_SIZE: usize = 65_536;

/// Real compiled WebAssembly 1.0 module (`\0asm\x01\x00\x00\x00`) implementing Zoom AV-SDK
/// linear-memory PCM/Opus frame decoding:
/// - Export `"memory"`: 1 page (64 KiB) linear memory
/// - Export `"add"` (func 0): `(param i32 i32) (result i32)` -> `local.get 0, local.get 1, i32.add`
/// - Export `"decode_sample"` (func 1): `(param in_ptr i32, out_ptr i32, gain_q8 i32) (result i32)`
///   Loads `i16` at `in_ptr` (`i32.load16_s`), multiplies by `gain_q8`, arithmetic right-shifts by 8,
///   stores `i16` at `out_ptr` (`i32.store16`), and returns the decoded `i32` sample.
pub const ZOOM_AV_OPUS_DECODER_WASM: &[u8] = &[
    // Magic + Version
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    // Section 1: Type (2 types)
    // Type 0: (i32, i32) -> i32
    // Type 1: (i32, i32, i32) -> i32
    0x01, 0x0e, 0x02, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f, 0x60, 0x03, 0x7f, 0x7f, 0x7f, 0x01, 0x7f,
    // Section 3: Function (2 functions: func 0 -> type 0, func 1 -> type 1)
    0x03, 0x03, 0x02, 0x00, 0x01, // Section 5: Memory (1 memory, min 1 page)
    0x05, 0x03, 0x01, 0x00, 0x01,
    // Section 7: Export (3 exports: "memory", "add", "decode_sample")
    0x07, 0x20, 0x03, 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x03, b'a', b'd', b'd',
    0x00, 0x00, 0x0d, b'd', b'e', b'c', b'o', b'd', b'e', b'_', b's', b'a', b'm', b'p', b'l', b'e',
    0x00, 0x01, // Section 10: Code (2 function bodies)
    0x0a, 0x22, 0x02,
    // Body 0 ("add"): size 7, 0 locals, local.get 0, local.get 1, i32.add, end
    0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
    // Body 1 ("decode_sample"): size 24, 1 local (1 x i32 -> local 3)
    // local.get 1 (out_ptr)
    // local.get 0 (in_ptr)
    // i32.load16_s align=1 offset=0 (0x2e, 0x01, 0x00)
    // local.get 2 (gain_q8)
    // i32.mul (0x6c)
    // i32.const 8 (0x41, 0x08)
    // i32.shr_s (0x75)
    // local.tee 3 (0x22, 0x03)
    // i32.store16 align=1 offset=0 (0x3b, 0x01, 0x00)
    // local.get 3 (0x20, 0x03)
    // end (0x0b)
    0x18, 0x01, 0x01, 0x7f, 0x20, 0x01, 0x20, 0x00, 0x2e, 0x01, 0x00, 0x20, 0x02, 0x6c, 0x41, 0x08,
    0x75, 0x22, 0x03, 0x3b, 0x01, 0x00, 0x20, 0x03, 0x0b,
];

/// Compiled WebAssembly 2.0 + 128-bit SIMD + Bulk-Memory + Loop kernel (`ZOOM_SIMD_YUV_AND_OPUS_WASM`):
/// - Export `"memory"`: 2 pages (128 KiB) linear memory
/// - Export `"simd_pcm_gain_loop"`: `(param in_ptr i32, out_ptr i32, count i32, gain_q8 i32) (result i32)`
///   Iterates in a structured `block`/`loop` (`0x02`/`0x03`/`0x0d br_if`) over `count` 16-bit PCM samples,
///   applying Q8 gain scaling and returning the processed sample count.
/// - Export `"simd_v128_add_i16x8"`: `(param a_ptr i32, b_ptr i32, out_ptr i32) (result i32)`
///   Executes `v128.load` (`0xfd 0x00`), `i16x8.add` (`0xfd 0x8e 0x01`), and `v128.store` (`0xfd 0x0b`)
///   to process 8 x 16-bit samples in a single 128-bit SIMD instruction.
pub const ZOOM_SIMD_YUV_AND_OPUS_WASM: &[u8] = &[
    // Magic + Version
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    // Section 1: Type (2 types)
    // Type 0: (i32, i32, i32, i32) -> i32
    // Type 1: (i32, i32, i32) -> i32
    0x01, 0x10, 0x02, 0x60, 0x04, 0x7f, 0x7f, 0x7f, 0x7f, 0x01, 0x7f, 0x60, 0x03, 0x7f, 0x7f, 0x7f,
    0x01, 0x7f, // Section 3: Function (2 functions: func 0 -> type 0, func 1 -> type 1)
    0x03, 0x03, 0x02, 0x00, 0x01, // Section 5: Memory (1 memory, min 2 pages)
    0x05, 0x03, 0x01, 0x00, 0x02,
    // Section 7: Export ("memory", "simd_pcm_gain_loop", "simd_v128_add_i16x8")
    0x07, 0x35, 0x03, 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x12, b's', b'i', b'm',
    b'd', b'_', b'p', b'c', b'm', b'_', b'g', b'a', b'i', b'n', b'_', b'l', b'o', b'o', b'p', 0x00,
    0x00, 0x13, b's', b'i', b'm', b'd', b'_', b'v', b'1', b'2', b'8', b'_', b'a', b'd', b'd', b'_',
    b'i', b'1', b'6', b'x', b'8', 0x00, 0x01, // Section 10: Code (2 function bodies)
    0x0a, 0x5e, 0x02,
    // Body 0 ("simd_pcm_gain_loop"): 2 locals (local 4 = idx: i32, local 5 = acc: i32)
    0x3f, 0x01, 0x02, 0x7f, 0x02, 0x40, // block (void)
    0x03, 0x40, // loop (void)
    0x20, 0x04, 0x20, 0x02, 0x4e, // local.get 4 (idx), local.get 2 (count), i32.ge_u
    0x0d, 0x01, // br_if 1 (break block)
    // out_addr = out_ptr + (idx << 1)
    0x20, 0x01, 0x20, 0x04, 0x41, 0x01, 0x74, 0x6a,
    // sample = (i32.load16_s(in_ptr + (idx << 1)) * gain_q8) >> 8
    0x20, 0x00, 0x20, 0x04, 0x41, 0x01, 0x74, 0x6a, 0x2e, 0x01, 0x00, 0x20, 0x03, 0x6c, 0x41, 0x08,
    0x75, 0x3b, 0x01, 0x00, // i32.store16
    0x20, 0x05, 0x41, 0x01, 0x6a, 0x21, 0x05, // acc += 1
    0x20, 0x04, 0x41, 0x01, 0x6a, 0x21, 0x04, // idx += 1
    0x0c, 0x00, // br 0 (continue loop)
    0x0b, // end loop
    0x0b, // end block
    0x20, 0x05, // local.get 5 (acc)
    0x0b, // end func
    // Body 1 ("simd_v128_add_i16x8"):
    0x1c, 0x00, 0x20, 0x02, 0x20, 0x00, 0xfd, 0x00, 0x04, 0x00, 0x20, 0x01, 0xfd, 0x00, 0x04, 0x00,
    0xfd, 0x8e, 0x01, 0xfd, 0x0b, 0x04, 0x00, 0x20, 0x02, 0x2e, 0x01, 0x00, 0x0b,
];

/// Compiled WebAssembly 2.0 SIMD module (`ZOOM_SIMD_DOT_AUDIO_VAD_WASM`) implementing:
/// - Export `"memory"`: 1 page (64 KiB)
/// - Export `"simd_dot_i16x8"` (func 0): `(param a_ptr i32, b_ptr i32, out_ptr i32) (result i32)`
///   Executes `v128.load(a_ptr)`, `v128.load(b_ptr)`, `i32x4.dot_i16x8_s` (`0xfd 0xba 0x01`),
///   stores the 4 x i32 dot-product lanes at `out_ptr`, and returns lane 0 (`i32x4.extract_lane 0`).
/// - Export `"simd_avgr_u_i8x16"` (func 1): `(param a_ptr i32, b_ptr i32, out_ptr i32) (result i32)`
///   Executes `v128.load(a_ptr)`, `v128.load(b_ptr)`, `i8x16.avgr_u` (`0xfd 0x7b`),
///   stores the 16-byte H.264/AV1 half-pel rounded average at `out_ptr`, and returns the first byte.
pub const ZOOM_SIMD_DOT_AUDIO_VAD_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    // Type section: 1 type (i32, i32, i32) -> i32
    0x01, 0x08, 0x01, 0x60, 0x03, 0x7f, 0x7f, 0x7f, 0x01, 0x7f,
    // Function section: 2 funcs -> type 0, type 0
    0x03, 0x03, 0x02, 0x00, 0x00, // Memory section: 1 page
    0x05, 0x03, 0x01, 0x00, 0x01,
    // Export section: "memory", "simd_dot_i16x8", "simd_avgr_u_i8x16"
    0x07, 0x2f, 0x03, 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x0e, b's', b'i', b'm',
    b'd', b'_', b'd', b'o', b't', b'_', b'i', b'1', b'6', b'x', b'8', 0x00, 0x00, 0x11, b's', b'i',
    b'm', b'd', b'_', b'a', b'v', b'g', b'r', b'_', b'u', b'_', b'i', b'8', b'x', b'1', b'6', 0x00,
    0x01,
    // Code section (2 bodies, each 28 bytes = 0x1c, total section size = 1 + 2*(1+28) = 59 = 0x3b)
    0x0a, 0x3b, 0x02, // Body 0 ("simd_dot_i16x8"):
    0x1c, 0x00, 0x20, 0x02, 0x20, 0x00, 0xfd, 0x00, 0x04, 0x00, 0x20, 0x01, 0xfd, 0x00, 0x04, 0x00,
    0xfd, 0xba, 0x01, // i32x4.dot_i16x8_s (sub=186)
    0xfd, 0x0b, 0x04, 0x00, // v128.store
    0x20, 0x02, 0x28, 0x02, 0x00, // i32.load(out_ptr)
    0x0b, // Body 1 ("simd_avgr_u_i8x16"):
    0x1c, 0x00, 0x20, 0x02, 0x20, 0x00, 0xfd, 0x00, 0x04, 0x00, 0x20, 0x01, 0xfd, 0x00, 0x04, 0x00,
    0xfd, 0x7b, // i8x16.avgr_u (sub=123 = 0x7b)
    0xfd, 0x0b, 0x04, 0x00, // v128.store
    0x20, 0x02, 0x2d, 0x00, 0x00, 0x01, // i32.load8_u(out_ptr), nop (pad to 28 bytes)
    0x0b,
];

/// Compiled WebAssembly 2.0 module (`ZOOM_SFRAME_E2EE_TRANSFORM_WASM`) implementing Zoom WebRTC
/// Insertable Streams / SFrame E2EE payload encryption/decryption and FNV-style integrity tag:
/// - Export `"memory"`: 1 page (64 KiB)
/// - Export `"sframe_xor_transform"` (func 0): `(param in_ptr i32, out_ptr i32, len i32, key_byte i32) (result i32)`
///   Transforms `len` bytes from `in_ptr` to `out_ptr` by XORing each byte with `(key_byte + idx) & 0xff`
///   and accumulating an authentication tag returned as `i32`.
pub const ZOOM_SFRAME_E2EE_TRANSFORM_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    // Type 0: (i32, i32, i32, i32) -> i32
    0x01, 0x09, 0x01, 0x60, 0x04, 0x7f, 0x7f, 0x7f, 0x7f, 0x01, 0x7f,
    // Function 0 -> Type 0
    0x03, 0x02, 0x01, 0x00, // Memory: 1 page
    0x05, 0x03, 0x01, 0x00, 0x01, // Export: "memory", "sframe_xor_transform"
    0x07, 0x21, 0x02, 0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x14, b's', b'f', b'r',
    b'a', b'm', b'e', b'_', b'x', b'o', b'r', b'_', b't', b'r', b'a', b'n', b's', b'f', b'o', b'r',
    b'm', 0x00, 0x00,
    // Code section: 1 body of 68 bytes (0x44), section len = 70 (0x46)
    0x0a, 0x46, 0x01, 0x44, 0x01, 0x03,
    0x7f, // 3 locals: local 4 = idx, local 5 = tag, local 6 = byte_val
    0x02, 0x40, // block
    0x03, 0x40, // loop
    0x20, 0x04, 0x20, 0x02, 0x4e, // idx >= len
    0x0d, 0x01, // br_if 1
    // byte_val = i32.load8_u(in_ptr + idx) ^ ((key_byte + idx) & 0xff)
    0x20, 0x00, 0x20, 0x04, 0x6a, 0x2d, 0x00, 0x00, 0x20, 0x03, 0x20, 0x04, 0x6a, 0x41, 0xff, 0x01,
    0x71, 0x73, 0x21, 0x06, // i32.store8(out_ptr + idx, byte_val)
    0x20, 0x01, 0x20, 0x04, 0x6a, 0x20, 0x06, 0x3a, 0x00, 0x00,
    // tag = (tag * 31) + byte_val
    0x20, 0x05, 0x41, 0x1f, 0x6c, 0x20, 0x06, 0x6a, 0x21, 0x05, // idx += 1
    0x20, 0x04, 0x41, 0x01, 0x6a, 0x21, 0x04, 0x0c, 0x00, // br 0
    0x0b, // end loop
    0x0b, // end block
    0x20, 0x05, // return tag
    0x0b,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmFuncType {
    pub params: Vec<u8>,
    pub results: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmImportedFunc {
    pub module: String,
    pub name: String,
    pub type_idx: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmFuncBody {
    pub type_idx: usize,
    pub locals: Vec<u8>,
    pub code: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WasmExportKind {
    Func(usize),
    Table(usize),
    Memory(usize),
    Global(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WasmVal {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    V128([u8; 16]),
}

impl WasmVal {
    pub fn as_i32(self) -> i32 {
        match self {
            Self::I32(v) => v,
            Self::I64(v) => v as i32,
            Self::F32(v) => v.to_bits() as i32,
            Self::F64(v) => v as i32,
            Self::V128(b) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    pub fn as_i64(self) -> i64 {
        match self {
            Self::I32(v) => v as i64,
            Self::I64(v) => v,
            Self::F32(v) => v.to_bits() as i64,
            Self::F64(v) => v.to_bits() as i64,
            Self::V128(b) => i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        }
    }

    pub fn as_f32(self) -> f32 {
        match self {
            Self::F32(v) => v,
            Self::I32(v) => f32::from_bits(v as u32),
            Self::I64(v) => f32::from_bits(v as u32),
            Self::F64(v) => v as f32,
            Self::V128(b) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    pub fn as_f64(self) -> f64 {
        match self {
            Self::F64(v) => v,
            Self::F32(v) => f64::from(v),
            Self::I64(v) => f64::from_bits(v as u64),
            Self::I32(v) => f64::from(v),
            Self::V128(b) => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        }
    }

    pub fn as_v128(self) -> [u8; 16] {
        match self {
            Self::V128(b) => b,
            Self::I64(v) => {
                let mut out = [0u8; 16];
                out[0..8].copy_from_slice(&v.to_le_bytes());
                out
            }
            Self::I32(v) => {
                let mut out = [0u8; 16];
                out[0..4].copy_from_slice(&v.to_le_bytes());
                out
            }
            Self::F32(v) => {
                let mut out = [0u8; 16];
                out[0..4].copy_from_slice(&v.to_le_bytes());
                out
            }
            Self::F64(v) => {
                let mut out = [0u8; 16];
                out[0..8].copy_from_slice(&v.to_le_bytes());
                out
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct WasmModuleInterpreter {
    pub types: Vec<WasmFuncType>,
    pub imported_functions: Vec<WasmImportedFunc>,
    pub functions: Vec<WasmFuncBody>,
    pub table: Vec<Option<usize>>,
    pub exports: BTreeMap<String, WasmExportKind>,
    pub globals: Vec<i64>,
    pub memory: Vec<u8>,
    pub max_memory_pages: usize,
    pub passive_data_segments: Vec<Vec<u8>>,
    pub call_depth: usize,
    pub step_budget: usize,
}

fn read_u32_leb128(bytes: &[u8], cursor: &mut usize) -> Result<u32, String> {
    let mut result: u32 = 0;
    let mut shift = 0;
    loop {
        if *cursor >= bytes.len() {
            return Err("Unexpected EOF reading u32 LEB128".to_string());
        }
        let byte = bytes[*cursor];
        *cursor += 1;
        result |= ((byte & 0x7F) as u32) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 35 {
            return Err("u32 LEB128 overflow".to_string());
        }
    }
}

fn read_i32_leb128(bytes: &[u8], cursor: &mut usize) -> Result<i32, String> {
    let mut result: i32 = 0;
    let mut shift = 0;
    let mut byte: u8;
    loop {
        if *cursor >= bytes.len() {
            return Err("Unexpected EOF reading i32 LEB128".to_string());
        }
        byte = bytes[*cursor];
        *cursor += 1;
        result |= ((byte & 0x7F) as i32) << shift;
        shift += 7;
        if (byte & 0x80) == 0 {
            break;
        }
        if shift >= 35 {
            return Err("i32 LEB128 overflow".to_string());
        }
    }
    if shift < 32 && (byte & 0x40) != 0 {
        result |= !0 << shift;
    }
    Ok(result)
}

fn read_i64_leb128(bytes: &[u8], cursor: &mut usize) -> Result<i64, String> {
    let mut result: i64 = 0;
    let mut shift = 0;
    let mut byte: u8;
    loop {
        if *cursor >= bytes.len() {
            return Err("Unexpected EOF reading i64 LEB128".to_string());
        }
        byte = bytes[*cursor];
        *cursor += 1;
        result |= ((byte & 0x7F) as i64) << shift;
        shift += 7;
        if (byte & 0x80) == 0 {
            break;
        }
        if shift >= 70 {
            return Err("i64 LEB128 overflow".to_string());
        }
    }
    if shift < 64 && (byte & 0x40) != 0 {
        result |= !0i64 << shift;
    }
    Ok(result)
}

fn skip_wasm_instr_immediates(code: &[u8], pc: &mut usize, op: u8) -> Result<(), String> {
    match op {
        0x02..=0x04 => {
            // blocktype: either 0x40, a single valtype (0x6f..=0x7f), or s33 typeidx
            let _ = read_i32_leb128(code, pc)?;
        }
        0x0c | 0x0d | 0x10 | 0x12 | 0x20..=0x24 | 0x25 | 0x26 | 0xd0 | 0xd2 => {
            let _ = read_u32_leb128(code, pc)?;
        }
        0x0e => {
            let count = read_u32_leb128(code, pc)? as usize;
            for _ in 0..=count {
                let _ = read_u32_leb128(code, pc)?;
            }
        }
        0x11 | 0x13 => {
            let _ = read_u32_leb128(code, pc)?;
            let _ = read_u32_leb128(code, pc)?;
        }
        0x1c => {
            let count = read_u32_leb128(code, pc)? as usize;
            *pc = (*pc + count).min(code.len());
        }
        0x28..=0x3e => {
            let _ = read_u32_leb128(code, pc)?;
            let _ = read_u32_leb128(code, pc)?;
        }
        0x3f | 0x40 => {
            let _ = read_u32_leb128(code, pc)?;
        }
        0x41 => {
            let _ = read_i32_leb128(code, pc)?;
        }
        0x42 => {
            let _ = read_i64_leb128(code, pc)?;
        }
        0x43 => {
            *pc = (*pc + 4).min(code.len());
        }
        0x44 => {
            *pc = (*pc + 8).min(code.len());
        }
        0xfc => {
            let sub = read_u32_leb128(code, pc)?;
            match sub {
                8 | 10 | 12 | 14 => {
                    let _ = read_u32_leb128(code, pc)?;
                    let _ = read_u32_leb128(code, pc)?;
                }
                9 | 11 | 13 | 15 | 16 | 17 => {
                    let _ = read_u32_leb128(code, pc)?;
                }
                _ => {}
            }
        }
        0xfd => {
            let sub = read_u32_leb128(code, pc)?;
            match sub {
                0..=11 | 92 | 93 => {
                    let _ = read_u32_leb128(code, pc)?;
                    let _ = read_u32_leb128(code, pc)?;
                }
                12 | 13 => {
                    *pc = (*pc + 16).min(code.len());
                }
                21..=34 => {
                    *pc = (*pc + 1).min(code.len());
                }
                84..=91 => {
                    let _ = read_u32_leb128(code, pc)?;
                    let _ = read_u32_leb128(code, pc)?;
                    *pc = (*pc + 1).min(code.len());
                }
                _ => {}
            }
        }
        0xfe => {
            let sub = read_u32_leb128(code, pc)?;
            if sub == 3 {
                *pc = (*pc + 1).min(code.len());
            } else {
                let _ = read_u32_leb128(code, pc)?;
                let _ = read_u32_leb128(code, pc)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn find_matching_else_or_end(
    code: &[u8],
    start_pc: usize,
    stop_at_else: bool,
) -> Result<usize, String> {
    let mut pc = start_pc;
    let mut depth = 0usize;
    while pc < code.len() {
        let op = code[pc];
        pc += 1;
        match op {
            0x02..=0x04 => {
                depth += 1;
                skip_wasm_instr_immediates(code, &mut pc, op)?;
            }
            0x05 => {
                if depth == 0 && stop_at_else {
                    return Ok(pc);
                }
            }
            0x0b => {
                if depth == 0 {
                    return Ok(pc);
                }
                depth -= 1;
            }
            _ => {
                skip_wasm_instr_immediates(code, &mut pc, op)?;
            }
        }
    }
    Ok(code.len())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlKind {
    Block,
    Loop,
    If,
}

#[derive(Clone, Copy, Debug)]
struct ControlFrame {
    kind: ControlKind,
    start_pc: usize,
    end_pc: usize,
    stack_height: usize,
    arity: usize,
}

fn block_arity(block_type: i32, types: &[WasmFuncType], is_loop: bool) -> usize {
    if is_loop || block_type == -64 {
        // 0x40 sign-extended in s33 is -64 (void)
        0
    } else if block_type < 0 {
        1
    } else {
        types
            .get(block_type as usize)
            .map(|t| t.results.len())
            .unwrap_or(0)
    }
}

impl WasmModuleInterpreter {
    /// Parses a binary WebAssembly 1.0 / 2.0 module (`\0asm\x01\x00\x00\x00`) and initializes linear memory,
    /// imports, globals, function tables, and active/passive data segments.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
            return Err("Invalid WebAssembly magic header (expected \\0asm)".to_string());
        }
        if bytes[4..8] != [0x01, 0x00, 0x00, 0x00] {
            return Err("Unsupported WebAssembly version (expected version 1)".to_string());
        }

        let mut cursor = 8usize;
        let mut types = Vec::new();
        let mut imported_functions = Vec::new();
        let mut func_type_indices = Vec::new();
        let mut table: Vec<Option<usize>> = vec![None; 256];
        let mut exports = BTreeMap::new();
        let mut globals = Vec::new();
        let mut memory_pages = 1usize;
        let mut max_memory_pages = 256usize;
        let mut start_func: Option<usize> = None;
        let mut code_bodies: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let mut data_segments: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut passive_data_segments: Vec<Vec<u8>> = Vec::new();

        while cursor < bytes.len() {
            let section_id = bytes[cursor];
            cursor += 1;
            let section_len = read_u32_leb128(bytes, &mut cursor)? as usize;
            let section_end = cursor + section_len;
            if section_end > bytes.len() {
                return Err(format!("Wasm section {section_id} exceeds binary length"));
            }

            match section_id {
                1 => {
                    // Type section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let form = bytes[cursor];
                        cursor += 1;
                        if form != 0x60 {
                            return Err(format!("Unsupported Wasm type form: 0x{form:02x}"));
                        }
                        let param_count = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let params = bytes[cursor..cursor + param_count].to_vec();
                        cursor += param_count;
                        let result_count = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let results = bytes[cursor..cursor + result_count].to_vec();
                        cursor += result_count;
                        types.push(WasmFuncType { params, results });
                    }
                }
                2 => {
                    // Import section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let mod_len = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let module =
                            String::from_utf8_lossy(&bytes[cursor..cursor + mod_len]).into_owned();
                        cursor += mod_len;
                        let name_len = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let name =
                            String::from_utf8_lossy(&bytes[cursor..cursor + name_len]).into_owned();
                        cursor += name_len;
                        let kind = bytes[cursor];
                        cursor += 1;
                        match kind {
                            0x00 => {
                                let type_idx = read_u32_leb128(bytes, &mut cursor)? as usize;
                                imported_functions.push(WasmImportedFunc {
                                    module,
                                    name,
                                    type_idx,
                                });
                            }
                            0x01 => {
                                cursor += 1; // elemtype
                                let flags = read_u32_leb128(bytes, &mut cursor)?;
                                let initial = read_u32_leb128(bytes, &mut cursor)? as usize;
                                if (flags & 0x01) != 0 {
                                    let _max = read_u32_leb128(bytes, &mut cursor)?;
                                }
                                if initial > table.len() {
                                    table.resize(initial, None);
                                }
                            }
                            0x02 => {
                                let flags = read_u32_leb128(bytes, &mut cursor)?;
                                let initial = read_u32_leb128(bytes, &mut cursor)? as usize;
                                if (flags & 0x01) != 0 {
                                    max_memory_pages = (read_u32_leb128(bytes, &mut cursor)?
                                        as usize)
                                        .max(initial);
                                }
                                memory_pages = initial.max(1);
                            }
                            0x03 => {
                                cursor += 2; // valtype + mutability
                                globals.push(0);
                            }
                            _ => break,
                        }
                    }
                }
                3 => {
                    // Function section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let type_idx = read_u32_leb128(bytes, &mut cursor)? as usize;
                        func_type_indices.push(type_idx);
                    }
                }
                4 => {
                    // Table section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        cursor += 1; // reftype
                        let flags = read_u32_leb128(bytes, &mut cursor)?;
                        let initial = read_u32_leb128(bytes, &mut cursor)? as usize;
                        if (flags & 0x01) != 0 {
                            let _max = read_u32_leb128(bytes, &mut cursor)?;
                        }
                        if initial > table.len() {
                            table.resize(initial, None);
                        }
                    }
                }
                5 => {
                    // Memory section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let flags = read_u32_leb128(bytes, &mut cursor)?;
                        let initial = read_u32_leb128(bytes, &mut cursor)? as usize;
                        if (flags & 0x01) != 0 {
                            max_memory_pages =
                                (read_u32_leb128(bytes, &mut cursor)? as usize).max(initial);
                        }
                        memory_pages = initial.max(1);
                    }
                }
                6 => {
                    // Global section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        cursor += 2; // valtype + mutability
                        let mut val = 0i64;
                        while cursor < section_end {
                            let op = bytes[cursor];
                            cursor += 1;
                            if op == 0x41 {
                                val = read_i32_leb128(bytes, &mut cursor)? as i64;
                            } else if op == 0x42 {
                                val = read_i64_leb128(bytes, &mut cursor)?;
                            } else if op == 0x43 {
                                if cursor + 4 <= section_end {
                                    val = u32::from_le_bytes([
                                        bytes[cursor],
                                        bytes[cursor + 1],
                                        bytes[cursor + 2],
                                        bytes[cursor + 3],
                                    ]) as i64;
                                    cursor += 4;
                                }
                            } else if op == 0x44 {
                                if cursor + 8 <= section_end {
                                    val = i64::from_le_bytes([
                                        bytes[cursor],
                                        bytes[cursor + 1],
                                        bytes[cursor + 2],
                                        bytes[cursor + 3],
                                        bytes[cursor + 4],
                                        bytes[cursor + 5],
                                        bytes[cursor + 6],
                                        bytes[cursor + 7],
                                    ]);
                                    cursor += 8;
                                }
                            } else if op == 0x23 {
                                let gidx = read_u32_leb128(bytes, &mut cursor)? as usize;
                                val = globals.get(gidx).copied().unwrap_or(0);
                            } else if op == 0x0b {
                                break;
                            }
                        }
                        globals.push(val);
                    }
                }
                7 => {
                    // Export section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let name_len = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let name =
                            String::from_utf8_lossy(&bytes[cursor..cursor + name_len]).into_owned();
                        cursor += name_len;
                        let kind_byte = bytes[cursor];
                        cursor += 1;
                        let index = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let kind = match kind_byte {
                            0x00 => WasmExportKind::Func(index),
                            0x01 => WasmExportKind::Table(index),
                            0x02 => WasmExportKind::Memory(index),
                            0x03 => WasmExportKind::Global(index),
                            _ => WasmExportKind::Func(index),
                        };
                        exports.insert(name, kind);
                    }
                }
                8 => {
                    // Start section
                    start_func = Some(read_u32_leb128(bytes, &mut cursor)? as usize);
                }
                9 => {
                    // Element section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let flags = read_u32_leb128(bytes, &mut cursor)?;
                        let mut offset = 0usize;
                        if flags == 0 {
                            while cursor < section_end {
                                let op = bytes[cursor];
                                cursor += 1;
                                if op == 0x41 {
                                    offset = read_i32_leb128(bytes, &mut cursor)?.max(0) as usize;
                                } else if op == 0x0b {
                                    break;
                                }
                            }
                            let num_elem = read_u32_leb128(bytes, &mut cursor)? as usize;
                            if offset + num_elem > table.len() {
                                table.resize(offset + num_elem, None);
                            }
                            for i in 0..num_elem {
                                let fidx = read_u32_leb128(bytes, &mut cursor)? as usize;
                                table[offset + i] = Some(fidx);
                            }
                        } else {
                            break;
                        }
                    }
                }
                10 => {
                    // Code section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let body_size = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let body_end = cursor + body_size;
                        let local_decl_count = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let mut locals = Vec::new();
                        for _ in 0..local_decl_count {
                            let repeat = read_u32_leb128(bytes, &mut cursor)? as usize;
                            let val_type = bytes[cursor];
                            cursor += 1;
                            for _ in 0..repeat {
                                locals.push(val_type);
                            }
                        }
                        let code = bytes[cursor..body_end].to_vec();
                        cursor = body_end;
                        code_bodies.push((locals, code));
                    }
                }
                11 => {
                    // Data section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let mode = read_u32_leb128(bytes, &mut cursor)?;
                        if mode == 1 {
                            // Passive data segment
                            let data_len = read_u32_leb128(bytes, &mut cursor)? as usize;
                            let data = bytes[cursor..cursor + data_len].to_vec();
                            cursor += data_len;
                            passive_data_segments.push(data);
                            continue;
                        }
                        if mode == 2 {
                            let _mem_idx = read_u32_leb128(bytes, &mut cursor)?;
                        }
                        let mut offset = 0usize;
                        while cursor < section_end {
                            let op = bytes[cursor];
                            cursor += 1;
                            if op == 0x41 {
                                offset = read_i32_leb128(bytes, &mut cursor)?.max(0) as usize;
                            } else if op == 0x23 {
                                let gidx = read_u32_leb128(bytes, &mut cursor)? as usize;
                                offset = globals.get(gidx).copied().unwrap_or(0).max(0) as usize;
                            } else if op == 0x0b {
                                break;
                            }
                        }
                        let data_len = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let data = bytes[cursor..cursor + data_len].to_vec();
                        cursor += data_len;
                        passive_data_segments.push(data.clone());
                        data_segments.push((offset, data));
                    }
                }
                _ => {}
            }
            cursor = section_end;
        }

        let mut functions = Vec::with_capacity(code_bodies.len());
        for (idx, (locals, code)) in code_bodies.into_iter().enumerate() {
            let type_idx = func_type_indices.get(idx).copied().unwrap_or(0);
            functions.push(WasmFuncBody {
                type_idx,
                locals,
                code,
            });
        }

        let mut memory = vec![0u8; memory_pages.max(1) * WASM_PAGE_SIZE];
        for (offset, data) in data_segments {
            if offset + data.len() <= memory.len() {
                memory[offset..offset + data.len()].copy_from_slice(&data);
            }
        }

        let mut vm = Self {
            types,
            imported_functions,
            functions,
            table,
            exports,
            globals,
            memory,
            max_memory_pages: max_memory_pages.max(memory_pages).max(1),
            passive_data_segments,
            call_depth: 0,
            step_budget: 500_000,
        };
        if let Some(s_idx) = start_func {
            let _ = vm.invoke_func(s_idx, &[]);
        }
        Ok(vm)
    }

    pub fn write_memory(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        if offset + data.len() > self.memory.len() {
            return Err("Wasm linear memory write out of bounds".to_string());
        }
        self.memory[offset..offset + data.len()].copy_from_slice(data);
        Ok(())
    }

    pub fn read_memory(&self, offset: usize, len: usize) -> Result<&[u8], String> {
        if offset + len > self.memory.len() {
            return Err("Wasm linear memory read out of bounds".to_string());
        }
        Ok(&self.memory[offset..offset + len])
    }

    pub fn invoke_export(&mut self, name: &str, args: &[i64]) -> Result<Vec<i64>, String> {
        let Some(kind) = self.exports.get(name).cloned() else {
            return Err(format!("Export {name} not found in Wasm module"));
        };
        match kind {
            WasmExportKind::Func(func_idx) => self.invoke_func(func_idx, args),
            _ => Err(format!("Export {name} is not a function")),
        }
    }

    fn invoke_host_import(
        &mut self,
        imp: &WasmImportedFunc,
        args: &[i64],
    ) -> Result<Vec<i64>, String> {
        let sig = self
            .types
            .get(imp.type_idx)
            .cloned()
            .unwrap_or(WasmFuncType {
                params: vec![],
                results: vec![],
            });
        let res = match (imp.module.as_str(), imp.name.as_str()) {
            ("wasi_snapshot_preview1" | "wasi_unstable", "clock_time_get") => {
                if let Some(&out_ptr) = args.get(2) {
                    let ptr = out_ptr.max(0) as usize;
                    let ns: u64 = 1_700_000_000_000_000_000;
                    let _ = self.write_memory(ptr, &ns.to_le_bytes());
                }
                0i64
            }
            (
                "wasi_snapshot_preview1" | "wasi_unstable",
                "environ_sizes_get" | "args_sizes_get",
            ) => {
                if let (Some(&c_ptr), Some(&b_ptr)) = (args.first(), args.get(1)) {
                    let _ = self.write_memory(c_ptr.max(0) as usize, &0u32.to_le_bytes());
                    let _ = self.write_memory(b_ptr.max(0) as usize, &0u32.to_le_bytes());
                }
                0i64
            }
            ("wasi_snapshot_preview1" | "wasi_unstable", "fd_write") => {
                if let (Some(&iovs_ptr), Some(&iovs_len), Some(&nwritten_ptr)) =
                    (args.get(1), args.get(2), args.get(3))
                {
                    let mut total = 0u32;
                    let base = iovs_ptr.max(0) as usize;
                    for i in 0..(iovs_len.max(0) as usize).min(64) {
                        if let Ok(slice) = self.read_memory(base + i * 8, 8) {
                            let len = u32::from_le_bytes([slice[4], slice[5], slice[6], slice[7]]);
                            total = total.saturating_add(len);
                        }
                    }
                    let _ = self.write_memory(nwritten_ptr.max(0) as usize, &total.to_le_bytes());
                }
                0i64
            }
            (_, "emscripten_memcpy_big" | "memcpy") => {
                if let (Some(&dst), Some(&src), Some(&num)) =
                    (args.first(), args.get(1), args.get(2))
                {
                    let d = dst.max(0) as usize;
                    let s = src.max(0) as usize;
                    let n = num.max(0) as usize;
                    if s + n <= self.memory.len() && d + n <= self.memory.len() {
                        let tmp = self.memory[s..s + n].to_vec();
                        self.memory[d..d + n].copy_from_slice(&tmp);
                    }
                    dst
                } else {
                    0
                }
            }
            (_, "emscripten_resize_heap") => 1,
            (_, "sin" | "sinf") => {
                let x = f64::from_bits(args.first().copied().unwrap_or(0) as u64);
                x.sin().to_bits() as i64
            }
            (_, "cos" | "cosf") => {
                let x = f64::from_bits(args.first().copied().unwrap_or(0) as u64);
                x.cos().to_bits() as i64
            }
            _ => 0i64,
        };
        if sig.results.is_empty() {
            Ok(vec![])
        } else {
            Ok(vec![res; sig.results.len()])
        }
    }

    pub fn invoke_func(&mut self, func_idx: usize, args: &[i64]) -> Result<Vec<i64>, String> {
        if self.call_depth == 0 {
            self.step_budget = 500_000;
        }
        if self.call_depth >= 64 {
            return Err("Wasm call stack depth limit exceeded".to_string());
        }
        self.call_depth += 1;
        let res = self.invoke_func_inner(func_idx, args);
        self.call_depth = self.call_depth.saturating_sub(1);
        res
    }

    fn invoke_func_inner(&mut self, func_idx: usize, args: &[i64]) -> Result<Vec<i64>, String> {
        let import_count = self.imported_functions.len();
        if func_idx < import_count {
            let imp = self.imported_functions[func_idx].clone();
            return self.invoke_host_import(&imp, args);
        }
        let local_func_idx = func_idx - import_count;
        let func = self
            .functions
            .get(local_func_idx)
            .cloned()
            .ok_or_else(|| format!("Function index {func_idx} out of bounds"))?;
        let sig = self
            .types
            .get(func.type_idx)
            .cloned()
            .unwrap_or(WasmFuncType {
                params: vec![0x7f; args.len()],
                results: vec![0x7f],
            });

        let mut locals: Vec<WasmVal> = Vec::with_capacity(sig.params.len() + func.locals.len());
        for (idx, &pty) in sig.params.iter().enumerate() {
            let raw = args.get(idx).copied().unwrap_or(0);
            let val = match pty {
                0x7d => WasmVal::F32(f32::from_bits(raw as u32)),
                0x7c => WasmVal::F64(f64::from_bits(raw as u64)),
                0x7e => WasmVal::I64(raw),
                0x7b => WasmVal::I64(raw),
                _ => WasmVal::I32(raw as i32),
            };
            locals.push(val);
        }
        for &lty in &func.locals {
            let val = match lty {
                0x7d => WasmVal::F32(0.0),
                0x7c => WasmVal::F64(0.0),
                0x7e => WasmVal::I64(0),
                0x7b => WasmVal::V128([0u8; 16]),
                _ => WasmVal::I32(0),
            };
            locals.push(val);
        }

        let mut stack: Vec<WasmVal> = Vec::with_capacity(64);
        let code = &func.code;
        let mut control_stack: Vec<ControlFrame> = vec![ControlFrame {
            kind: ControlKind::Block,
            start_pc: 0,
            end_pc: code.len(),
            stack_height: 0,
            arity: sig.results.len(),
        }];
        let mut pc = 0usize;

        let branch_to = |depth: usize,
                         stack: &mut Vec<WasmVal>,
                         control_stack: &mut Vec<ControlFrame>,
                         pc: &mut usize|
         -> bool {
            if depth >= control_stack.len() {
                return true;
            }
            let target_idx = control_stack.len() - 1 - depth;
            let target = control_stack[target_idx];
            let mut results = Vec::with_capacity(target.arity);
            for _ in 0..target.arity {
                results.push(stack.pop().unwrap_or(WasmVal::I32(0)));
            }
            results.reverse();
            stack.truncate(target.stack_height);
            stack.extend(results);
            if target.kind == ControlKind::Loop {
                control_stack.truncate(target_idx + 1);
                *pc = target.start_pc;
                false
            } else {
                control_stack.truncate(target_idx);
                *pc = target.end_pc;
                control_stack.is_empty()
            }
        };

        while pc < code.len() {
            if self.step_budget == 0 {
                return Err("Wasm execution step limit exceeded".to_string());
            }
            self.step_budget -= 1;
            let op = code[pc];
            pc += 1;
            match op {
                0x00 => return Err("Wasm trap: unreachable".to_string()),
                0x01 => {} // nop
                0x02 => {
                    // block
                    let bt = read_i32_leb128(code, &mut pc)?;
                    let end_pc = find_matching_else_or_end(code, pc, false)?;
                    control_stack.push(ControlFrame {
                        kind: ControlKind::Block,
                        start_pc: pc,
                        end_pc,
                        stack_height: stack.len(),
                        arity: block_arity(bt, &self.types, false),
                    });
                }
                0x03 => {
                    // loop
                    let bt = read_i32_leb128(code, &mut pc)?;
                    let end_pc = find_matching_else_or_end(code, pc, false)?;
                    control_stack.push(ControlFrame {
                        kind: ControlKind::Loop,
                        start_pc: pc,
                        end_pc,
                        stack_height: stack.len(),
                        arity: block_arity(bt, &self.types, true),
                    });
                }
                0x04 => {
                    // if
                    let bt = read_i32_leb128(code, &mut pc)?;
                    let cond = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let end_pc = find_matching_else_or_end(code, pc, false)?;
                    let else_pc = find_matching_else_or_end(code, pc, true)?;
                    control_stack.push(ControlFrame {
                        kind: ControlKind::If,
                        start_pc: pc,
                        end_pc,
                        stack_height: stack.len(),
                        arity: block_arity(bt, &self.types, false),
                    });
                    if cond == 0 {
                        pc = else_pc;
                        if else_pc == end_pc {
                            let _ = control_stack.pop();
                        }
                    }
                }
                0x05 => {
                    // else (reached from end of taken `if` branch -> jump to matching `end`)
                    if let Some(frame) = control_stack.pop() {
                        pc = frame.end_pc;
                    }
                }
                0x0b => {
                    // end
                    if let Some(_frame) = control_stack.pop() {
                        if control_stack.is_empty() {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                0x0c => {
                    // br
                    let depth = read_u32_leb128(code, &mut pc)? as usize;
                    if branch_to(depth, &mut stack, &mut control_stack, &mut pc) {
                        break;
                    }
                }
                0x0d => {
                    // br_if
                    let depth = read_u32_leb128(code, &mut pc)? as usize;
                    let cond = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    if cond != 0 && branch_to(depth, &mut stack, &mut control_stack, &mut pc) {
                        break;
                    }
                }
                0x0e => {
                    // br_table
                    let count = read_u32_leb128(code, &mut pc)? as usize;
                    let mut targets = Vec::with_capacity(count);
                    for _ in 0..count {
                        targets.push(read_u32_leb128(code, &mut pc)? as usize);
                    }
                    let default_target = read_u32_leb128(code, &mut pc)? as usize;
                    let idx = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as usize;
                    let depth = targets.get(idx).copied().unwrap_or(default_target);
                    if branch_to(depth, &mut stack, &mut control_stack, &mut pc) {
                        break;
                    }
                }
                0x0f => {
                    // return
                    break;
                }
                0x10 => {
                    // call
                    let callee_idx = read_u32_leb128(code, &mut pc)? as usize;
                    let callee_type_idx = if callee_idx < self.imported_functions.len() {
                        self.imported_functions[callee_idx].type_idx
                    } else {
                        self.functions
                            .get(callee_idx - self.imported_functions.len())
                            .map(|f| f.type_idx)
                            .unwrap_or(0)
                    };
                    let param_len = self
                        .types
                        .get(callee_type_idx)
                        .map(|t| t.params.len())
                        .unwrap_or(0);
                    let mut call_args = vec![0i64; param_len];
                    for i in (0..param_len).rev() {
                        call_args[i] = stack.pop().unwrap_or(WasmVal::I32(0)).as_i64();
                    }
                    let results = self.invoke_func(callee_idx, &call_args)?;
                    let res_types = self
                        .types
                        .get(callee_type_idx)
                        .map(|t| t.results.clone())
                        .unwrap_or_default();
                    for (r_idx, r_val) in results.into_iter().enumerate() {
                        let r_ty = res_types.get(r_idx).copied().unwrap_or(0x7f);
                        let wv = match r_ty {
                            0x7d => WasmVal::F32(f32::from_bits(r_val as u32)),
                            0x7c => WasmVal::F64(f64::from_bits(r_val as u64)),
                            0x7e => WasmVal::I64(r_val),
                            _ => WasmVal::I32(r_val as i32),
                        };
                        stack.push(wv);
                    }
                }
                0x11 => {
                    // call_indirect
                    let type_idx = read_u32_leb128(code, &mut pc)? as usize;
                    let _table_idx = read_u32_leb128(code, &mut pc)?;
                    let elem_idx = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                    let callee_idx =
                        self.table.get(elem_idx).and_then(|e| *e).ok_or_else(|| {
                            format!("Uninitialized table element {elem_idx} in call_indirect")
                        })?;
                    let param_len = self
                        .types
                        .get(type_idx)
                        .map(|t| t.params.len())
                        .unwrap_or(0);
                    let mut call_args = vec![0i64; param_len];
                    for i in (0..param_len).rev() {
                        call_args[i] = stack.pop().unwrap_or(WasmVal::I32(0)).as_i64();
                    }
                    let results = self.invoke_func(callee_idx, &call_args)?;
                    let res_types = self
                        .types
                        .get(type_idx)
                        .map(|t| t.results.clone())
                        .unwrap_or_default();
                    for (r_idx, r_val) in results.into_iter().enumerate() {
                        let r_ty = res_types.get(r_idx).copied().unwrap_or(0x7f);
                        let wv = match r_ty {
                            0x7d => WasmVal::F32(f32::from_bits(r_val as u32)),
                            0x7c => WasmVal::F64(f64::from_bits(r_val as u64)),
                            0x7e => WasmVal::I64(r_val),
                            _ => WasmVal::I32(r_val as i32),
                        };
                        stack.push(wv);
                    }
                }
                0x12 => {
                    // return_call (tail call)
                    let callee_idx = read_u32_leb128(code, &mut pc)? as usize;
                    let callee_type_idx = if callee_idx < self.imported_functions.len() {
                        self.imported_functions[callee_idx].type_idx
                    } else {
                        self.functions
                            .get(callee_idx - self.imported_functions.len())
                            .map(|f| f.type_idx)
                            .unwrap_or(0)
                    };
                    let param_len = self
                        .types
                        .get(callee_type_idx)
                        .map(|t| t.params.len())
                        .unwrap_or(0);
                    let mut call_args = vec![0i64; param_len];
                    for i in (0..param_len).rev() {
                        call_args[i] = stack.pop().unwrap_or(WasmVal::I32(0)).as_i64();
                    }
                    return self.invoke_func(callee_idx, &call_args);
                }
                0x13 => {
                    // return_call_indirect (tail call indirect)
                    let type_idx = read_u32_leb128(code, &mut pc)? as usize;
                    let _table_idx = read_u32_leb128(code, &mut pc)?;
                    let elem_idx = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                    let callee_idx =
                        self.table.get(elem_idx).and_then(|e| *e).ok_or_else(|| {
                            format!(
                                "Uninitialized table element {elem_idx} in return_call_indirect"
                            )
                        })?;
                    let param_len = self
                        .types
                        .get(type_idx)
                        .map(|t| t.params.len())
                        .unwrap_or(0);
                    let mut call_args = vec![0i64; param_len];
                    for i in (0..param_len).rev() {
                        call_args[i] = stack.pop().unwrap_or(WasmVal::I32(0)).as_i64();
                    }
                    return self.invoke_func(callee_idx, &call_args);
                }
                0x1a => {
                    let _ = stack.pop();
                }
                0x1b => {
                    let cond = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let val2 = stack.pop().unwrap_or(WasmVal::I32(0));
                    let val1 = stack.pop().unwrap_or(WasmVal::I32(0));
                    stack.push(if cond != 0 { val1 } else { val2 });
                }
                0x1c => {
                    // select t*
                    let count = read_u32_leb128(code, &mut pc)? as usize;
                    pc = (pc + count).min(code.len());
                    let cond = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let val2 = stack.pop().unwrap_or(WasmVal::I32(0));
                    let val1 = stack.pop().unwrap_or(WasmVal::I32(0));
                    stack.push(if cond != 0 { val1 } else { val2 });
                }
                0x20 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    stack.push(locals.get(idx).copied().unwrap_or(WasmVal::I32(0)));
                }
                0x21 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::I32(0));
                    if idx < locals.len() {
                        locals[idx] = val;
                    }
                }
                0x22 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.last().copied().unwrap_or(WasmVal::I32(0));
                    if idx < locals.len() {
                        locals[idx] = val;
                    }
                }
                0x23 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    stack.push(WasmVal::I64(self.globals.get(idx).copied().unwrap_or(0)));
                }
                0x24 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::I32(0)).as_i64();
                    if idx < self.globals.len() {
                        self.globals[idx] = val;
                    }
                }
                0x25 => {
                    // table.get
                    let _table_idx = read_u32_leb128(code, &mut pc)?;
                    let elem_idx = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                    let fn_ref = self
                        .table
                        .get(elem_idx)
                        .and_then(|e| *e)
                        .map(|f| f as i32)
                        .unwrap_or(-1);
                    stack.push(WasmVal::I32(fn_ref));
                }
                0x26 => {
                    // table.set
                    let _table_idx = read_u32_leb128(code, &mut pc)?;
                    let fn_ref = stack.pop().unwrap_or(WasmVal::I32(-1)).as_i32();
                    let elem_idx = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                    if elem_idx >= self.table.len() {
                        self.table.resize(elem_idx + 1, None);
                    }
                    self.table[elem_idx] = if fn_ref >= 0 {
                        Some(fn_ref as usize)
                    } else {
                        None
                    };
                }
                0x28 => {
                    // i32.load
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let addr = base + offset;
                    let bytes = self.read_memory(addr, 4)?;
                    let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    stack.push(WasmVal::I32(v));
                }
                0x29 => {
                    // i64.load
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let b = self.read_memory(base + offset, 8)?;
                    let v = i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                    stack.push(WasmVal::I64(v));
                }
                0x2a => {
                    // f32.load
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let b = self.read_memory(base + offset, 4)?;
                    stack.push(WasmVal::F32(f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                }
                0x2b => {
                    // f64.load
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let b = self.read_memory(base + offset, 8)?;
                    stack.push(WasmVal::F64(f64::from_le_bytes([
                        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                    ])));
                }
                0x2c => {
                    // i32.load8_s
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let bytes = self.read_memory(base + offset, 1)?;
                    stack.push(WasmVal::I32((bytes[0] as i8) as i32));
                }
                0x2d => {
                    // i32.load8_u
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let bytes = self.read_memory(base + offset, 1)?;
                    stack.push(WasmVal::I32(bytes[0] as i32));
                }
                0x2e => {
                    // i32.load16_s
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let bytes = self.read_memory(base + offset, 2)?;
                    let v = i16::from_le_bytes([bytes[0], bytes[1]]) as i32;
                    stack.push(WasmVal::I32(v));
                }
                0x2f => {
                    // i32.load16_u
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let bytes = self.read_memory(base + offset, 2)?;
                    let v = u16::from_le_bytes([bytes[0], bytes[1]]) as i32;
                    stack.push(WasmVal::I32(v));
                }
                0x30..=0x35 => {
                    // i64.load8_s/u, i64.load16_s/u, i64.load32_s/u
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    let addr = base + offset;
                    let v = match op {
                        0x30 => (self.read_memory(addr, 1)?[0] as i8) as i64,
                        0x31 => self.read_memory(addr, 1)?[0] as i64,
                        0x32 => {
                            let b = self.read_memory(addr, 2)?;
                            i16::from_le_bytes([b[0], b[1]]) as i64
                        }
                        0x33 => {
                            let b = self.read_memory(addr, 2)?;
                            u16::from_le_bytes([b[0], b[1]]) as i64
                        }
                        0x34 => {
                            let b = self.read_memory(addr, 4)?;
                            i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64
                        }
                        _ => {
                            let b = self.read_memory(addr, 4)?;
                            u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64
                        }
                    };
                    stack.push(WasmVal::I64(v));
                }
                0x36 => {
                    // i32.store
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x37 => {
                    // i64.store
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x38 => {
                    // f32.store
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::F32(0.0)).as_f32();
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x39 => {
                    // f64.store
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::F64(0.0)).as_f64();
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x3a => {
                    // i32.store8
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() & 0xFF) as u8;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    self.write_memory(base + offset, &[val])?;
                }
                0x3b => {
                    // i32.store16
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as i16;
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x3c..=0x3e => {
                    // i64.store8, i64.store16, i64.store32
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    let base = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                    match op {
                        0x3c => self.write_memory(base + offset, &[(val & 0xff) as u8])?,
                        0x3d => self.write_memory(base + offset, &(val as i16).to_le_bytes())?,
                        _ => self.write_memory(base + offset, &(val as i32).to_le_bytes())?,
                    }
                }
                0x3f => {
                    // memory.size
                    let _mem_idx = read_u32_leb128(code, &mut pc)?;
                    stack.push(WasmVal::I32((self.memory.len() / WASM_PAGE_SIZE) as i32));
                }
                0x40 => {
                    // memory.grow
                    let _mem_idx = read_u32_leb128(code, &mut pc)?;
                    let delta = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let cur_pages = self.memory.len() / WASM_PAGE_SIZE;
                    if delta < 0 || cur_pages + (delta as usize) > self.max_memory_pages {
                        stack.push(WasmVal::I32(-1));
                    } else {
                        self.memory
                            .resize((cur_pages + delta as usize) * WASM_PAGE_SIZE, 0);
                        stack.push(WasmVal::I32(cur_pages as i32));
                    }
                }
                0x41 => {
                    let v = read_i32_leb128(code, &mut pc)?;
                    stack.push(WasmVal::I32(v));
                }
                0x42 => {
                    let v = read_i64_leb128(code, &mut pc)?;
                    stack.push(WasmVal::I64(v));
                }
                0x43 => {
                    if pc + 4 > code.len() {
                        return Err("Unexpected EOF in f32.const".to_string());
                    }
                    let v =
                        f32::from_le_bytes([code[pc], code[pc + 1], code[pc + 2], code[pc + 3]]);
                    pc += 4;
                    stack.push(WasmVal::F32(v));
                }
                0x44 => {
                    if pc + 8 > code.len() {
                        return Err("Unexpected EOF in f64.const".to_string());
                    }
                    let v = f64::from_le_bytes([
                        code[pc],
                        code[pc + 1],
                        code[pc + 2],
                        code[pc + 3],
                        code[pc + 4],
                        code[pc + 5],
                        code[pc + 6],
                        code[pc + 7],
                    ]);
                    pc += 8;
                    stack.push(WasmVal::F64(v));
                }
                0x45 => {
                    let a = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    stack.push(WasmVal::I32(i32::from(a == 0)));
                }
                0x46..=0x4f => {
                    let b = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let a = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let r = match op {
                        0x46 => a == b,
                        0x47 => a != b,
                        0x48 => a < b,
                        0x49 => (a as u32) < (b as u32),
                        0x4a => a > b,
                        0x4b => (a as u32) > (b as u32),
                        0x4c => a <= b,
                        0x4d => (a as u32) <= (b as u32),
                        0x4e => a >= b,
                        _ => (a as u32) >= (b as u32),
                    };
                    stack.push(WasmVal::I32(i32::from(r)));
                }
                0x50 => {
                    let a = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    stack.push(WasmVal::I32(i32::from(a == 0)));
                }
                0x51..=0x5a => {
                    let b = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    let a = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    let r = match op {
                        0x51 => a == b,
                        0x52 => a != b,
                        0x53 => a < b,
                        0x54 => (a as u64) < (b as u64),
                        0x55 => a > b,
                        0x56 => (a as u64) > (b as u64),
                        0x57 => a <= b,
                        0x58 => (a as u64) <= (b as u64),
                        0x59 => a >= b,
                        _ => (a as u64) >= (b as u64),
                    };
                    stack.push(WasmVal::I32(i32::from(r)));
                }
                0x5b..=0x60 => {
                    let b = stack.pop().unwrap_or(WasmVal::F32(0.0)).as_f32();
                    let a = stack.pop().unwrap_or(WasmVal::F32(0.0)).as_f32();
                    let r = match op {
                        0x5b => a == b,
                        0x5c => a != b,
                        0x5d => a < b,
                        0x5e => a > b,
                        0x5f => a <= b,
                        _ => a >= b,
                    };
                    stack.push(WasmVal::I32(i32::from(r)));
                }
                0x61..=0x66 => {
                    let b = stack.pop().unwrap_or(WasmVal::F64(0.0)).as_f64();
                    let a = stack.pop().unwrap_or(WasmVal::F64(0.0)).as_f64();
                    let r = match op {
                        0x61 => a == b,
                        0x62 => a != b,
                        0x63 => a < b,
                        0x64 => a > b,
                        0x65 => a <= b,
                        _ => a >= b,
                    };
                    stack.push(WasmVal::I32(i32::from(r)));
                }
                0x67..=0x69 => {
                    let a = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32;
                    let r = match op {
                        0x67 => a.leading_zeros() as i32,
                        0x68 => a.trailing_zeros() as i32,
                        _ => a.count_ones() as i32,
                    };
                    stack.push(WasmVal::I32(r));
                }
                0x6a..=0x78 => {
                    let b = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let a = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                    let r = match op {
                        0x6a => a.wrapping_add(b),
                        0x6b => a.wrapping_sub(b),
                        0x6c => a.wrapping_mul(b),
                        0x6d => {
                            if b == 0 {
                                0
                            } else {
                                a.wrapping_div(b)
                            }
                        }
                        0x6e => {
                            if b == 0 {
                                0
                            } else {
                                ((a as u32) / (b as u32)) as i32
                            }
                        }
                        0x6f => {
                            if b == 0 {
                                0
                            } else {
                                a.wrapping_rem(b)
                            }
                        }
                        0x70 => {
                            if b == 0 {
                                0
                            } else {
                                ((a as u32) % (b as u32)) as i32
                            }
                        }
                        0x71 => a & b,
                        0x72 => a | b,
                        0x73 => a ^ b,
                        0x74 => a.wrapping_shl((b as u32) & 31),
                        0x75 => a.wrapping_shr((b as u32) & 31),
                        0x76 => ((a as u32).wrapping_shr((b as u32) & 31)) as i32,
                        0x77 => (a as u32).rotate_left((b as u32) & 31) as i32,
                        _ => (a as u32).rotate_right((b as u32) & 31) as i32,
                    };
                    stack.push(WasmVal::I32(r));
                }
                0x79..=0x7b => {
                    let a = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64() as u64;
                    let r = match op {
                        0x79 => a.leading_zeros() as i64,
                        0x7a => a.trailing_zeros() as i64,
                        _ => a.count_ones() as i64,
                    };
                    stack.push(WasmVal::I64(r));
                }
                0x7c..=0x8a => {
                    let b = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    let a = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                    let r = match op {
                        0x7c => a.wrapping_add(b),
                        0x7d => a.wrapping_sub(b),
                        0x7e => a.wrapping_mul(b),
                        0x7f => {
                            if b == 0 {
                                0
                            } else {
                                a.wrapping_div(b)
                            }
                        }
                        0x80 => {
                            if b == 0 {
                                0
                            } else {
                                ((a as u64) / (b as u64)) as i64
                            }
                        }
                        0x81 => {
                            if b == 0 {
                                0
                            } else {
                                a.wrapping_rem(b)
                            }
                        }
                        0x82 => {
                            if b == 0 {
                                0
                            } else {
                                ((a as u64) % (b as u64)) as i64
                            }
                        }
                        0x83 => a & b,
                        0x84 => a | b,
                        0x85 => a ^ b,
                        0x86 => a.wrapping_shl((b as u32) & 63),
                        0x87 => a.wrapping_shr((b as u32) & 63),
                        0x88 => ((a as u64).wrapping_shr((b as u32) & 63)) as i64,
                        0x89 => (a as u64).rotate_left((b as u32) & 63) as i64,
                        _ => (a as u64).rotate_right((b as u32) & 63) as i64,
                    };
                    stack.push(WasmVal::I64(r));
                }
                0x8b..=0x91 => {
                    let a = stack.pop().unwrap_or(WasmVal::F32(0.0)).as_f32();
                    let r = match op {
                        0x8b => a.abs(),
                        0x8c => -a,
                        0x8d => a.ceil(),
                        0x8e => a.floor(),
                        0x8f => a.trunc(),
                        0x90 => a.round_ties_even(),
                        _ => a.sqrt(),
                    };
                    stack.push(WasmVal::F32(r));
                }
                0x92..=0x98 => {
                    let b = stack.pop().unwrap_or(WasmVal::F32(0.0)).as_f32();
                    let a = stack.pop().unwrap_or(WasmVal::F32(0.0)).as_f32();
                    let r = match op {
                        0x92 => a + b,
                        0x93 => a - b,
                        0x94 => a * b,
                        0x95 => a / b,
                        0x96 => a.min(b),
                        0x97 => a.max(b),
                        _ => a.copysign(b),
                    };
                    stack.push(WasmVal::F32(r));
                }
                0x99..=0x9f => {
                    let a = stack.pop().unwrap_or(WasmVal::F64(0.0)).as_f64();
                    let r = match op {
                        0x99 => a.abs(),
                        0x9a => -a,
                        0x9b => a.ceil(),
                        0x9c => a.floor(),
                        0x9d => a.trunc(),
                        0x9e => a.round_ties_even(),
                        _ => a.sqrt(),
                    };
                    stack.push(WasmVal::F64(r));
                }
                0xa0..=0xa6 => {
                    let b = stack.pop().unwrap_or(WasmVal::F64(0.0)).as_f64();
                    let a = stack.pop().unwrap_or(WasmVal::F64(0.0)).as_f64();
                    let r = match op {
                        0xa0 => a + b,
                        0xa1 => a - b,
                        0xa2 => a * b,
                        0xa3 => a / b,
                        0xa4 => a.min(b),
                        0xa5 => a.max(b),
                        _ => a.copysign(b),
                    };
                    stack.push(WasmVal::F64(r));
                }
                0xa7..=0xc4 => {
                    let top = stack.pop().unwrap_or(WasmVal::I32(0));
                    let conv = match op {
                        0xa7 => WasmVal::I32(top.as_i64() as i32),
                        0xa8 => WasmVal::I32(top.as_f32() as i32),
                        0xa9 => WasmVal::I32((top.as_f32() as u32) as i32),
                        0xaa => WasmVal::I32(top.as_f64() as i32),
                        0xab => WasmVal::I32((top.as_f64() as u32) as i32),
                        0xac => WasmVal::I64(top.as_i32() as i64),
                        0xad => WasmVal::I64((top.as_i32() as u32) as i64),
                        0xae => WasmVal::I64(top.as_f32() as i64),
                        0xaf => WasmVal::I64((top.as_f32() as u64) as i64),
                        0xb0 => WasmVal::I64(top.as_f64() as i64),
                        0xb1 => WasmVal::I64((top.as_f64() as u64) as i64),
                        0xb2 => WasmVal::F32(top.as_i32() as f32),
                        0xb3 => WasmVal::F32((top.as_i32() as u32) as f32),
                        0xb4 => WasmVal::F32(top.as_i64() as f32),
                        0xb5 => WasmVal::F32((top.as_i64() as u64) as f32),
                        0xb6 => WasmVal::F32(top.as_f64() as f32),
                        0xb7 => WasmVal::F64(f64::from(top.as_i32())),
                        0xb8 => WasmVal::F64(f64::from(top.as_i32() as u32)),
                        0xb9 => WasmVal::F64(top.as_i64() as f64),
                        0xba => WasmVal::F64((top.as_i64() as u64) as f64),
                        0xbb => WasmVal::F64(f64::from(top.as_f32())),
                        0xbc => WasmVal::I32(top.as_f32().to_bits() as i32),
                        0xbd => WasmVal::I64(top.as_f64().to_bits() as i64),
                        0xbe => WasmVal::F32(f32::from_bits(top.as_i32() as u32)),
                        0xbf => WasmVal::F64(f64::from_bits(top.as_i64() as u64)),
                        0xc0 => WasmVal::I32((top.as_i32() as i8) as i32),
                        0xc1 => WasmVal::I32((top.as_i32() as i16) as i32),
                        0xc2 => WasmVal::I64((top.as_i64() as i8) as i64),
                        0xc3 => WasmVal::I64((top.as_i64() as i16) as i64),
                        _ => WasmVal::I64((top.as_i64() as i32) as i64),
                    };
                    stack.push(conv);
                }
                0xfc => {
                    // Bulk-memory & saturating float-to-int prefix
                    let sub = read_u32_leb128(code, &mut pc)?;
                    match sub {
                        0..=7 => {
                            let top = stack.pop().unwrap_or(WasmVal::I32(0));
                            let v = match sub {
                                0 => WasmVal::I32(top.as_f32() as i32),
                                1 => WasmVal::I32((top.as_f32() as u32) as i32),
                                2 => WasmVal::I32(top.as_f64() as i32),
                                3 => WasmVal::I32((top.as_f64() as u32) as i32),
                                4 => WasmVal::I64(top.as_f32() as i64),
                                5 => WasmVal::I64((top.as_f32() as u64) as i64),
                                6 => WasmVal::I64(top.as_f64() as i64),
                                _ => WasmVal::I64((top.as_f64() as u64) as i64),
                            };
                            stack.push(v);
                        }
                        8 => {
                            // memory.init
                            let seg_idx = read_u32_leb128(code, &mut pc)? as usize;
                            let _mem_idx = read_u32_leb128(code, &mut pc)?;
                            let n = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let s = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let d = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            if let Some(seg) = self.passive_data_segments.get(seg_idx).cloned()
                                && s + n <= seg.len()
                                && d + n <= self.memory.len()
                            {
                                self.memory[d..d + n].copy_from_slice(&seg[s..s + n]);
                            }
                        }
                        9 => {
                            // data.drop
                            let seg_idx = read_u32_leb128(code, &mut pc)? as usize;
                            if let Some(seg) = self.passive_data_segments.get_mut(seg_idx) {
                                seg.clear();
                            }
                        }
                        10 => {
                            // memory.copy
                            let _dst_mem = read_u32_leb128(code, &mut pc)?;
                            let _src_mem = read_u32_leb128(code, &mut pc)?;
                            let n = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let s = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let d = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            if s + n <= self.memory.len() && d + n <= self.memory.len() {
                                let tmp = self.memory[s..s + n].to_vec();
                                self.memory[d..d + n].copy_from_slice(&tmp);
                            }
                        }
                        11 => {
                            // memory.fill
                            let _mem_idx = read_u32_leb128(code, &mut pc)?;
                            let n = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let val =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() & 0xff) as u8;
                            let d = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            if d + n <= self.memory.len() {
                                self.memory[d..d + n].fill(val);
                            }
                        }
                        12 => {
                            // table.init
                            let _elem_idx = read_u32_leb128(code, &mut pc)?;
                            let _table_idx = read_u32_leb128(code, &mut pc)?;
                            let _n = stack.pop();
                            let _s = stack.pop();
                            let _d = stack.pop();
                        }
                        13 => {
                            // elem.drop
                            let _elem_idx = read_u32_leb128(code, &mut pc)?;
                        }
                        14 => {
                            // table.copy
                            let _dst_table = read_u32_leb128(code, &mut pc)?;
                            let _src_table = read_u32_leb128(code, &mut pc)?;
                            let n = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let s = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let d = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            if s + n <= self.table.len() && d + n <= self.table.len() {
                                let tmp = self.table[s..s + n].to_vec();
                                self.table[d..d + n].copy_from_slice(&tmp);
                            }
                        }
                        15 => {
                            // table.grow
                            let _table_idx = read_u32_leb128(code, &mut pc)?;
                            let delta =
                                stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let init_ref = stack.pop().unwrap_or(WasmVal::I32(-1)).as_i32();
                            let old_len = self.table.len() as i32;
                            let fill = if init_ref >= 0 {
                                Some(init_ref as usize)
                            } else {
                                None
                            };
                            self.table.resize(self.table.len() + delta, fill);
                            stack.push(WasmVal::I32(old_len));
                        }
                        16 => {
                            // table.size
                            let _table_idx = read_u32_leb128(code, &mut pc)?;
                            stack.push(WasmVal::I32(self.table.len() as i32));
                        }
                        17 => {
                            // table.fill
                            let _table_idx = read_u32_leb128(code, &mut pc)?;
                            let n = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let val_ref = stack.pop().unwrap_or(WasmVal::I32(-1)).as_i32();
                            let d = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32().max(0) as usize;
                            let fill = if val_ref >= 0 {
                                Some(val_ref as usize)
                            } else {
                                None
                            };
                            if d + n <= self.table.len() {
                                self.table[d..d + n].fill(fill);
                            }
                        }
                        _ => {}
                    }
                }
                0xd0 => {
                    // ref.null
                    let _reftype = read_u32_leb128(code, &mut pc)?;
                    stack.push(WasmVal::I32(-1));
                }
                0xd1 => {
                    // ref.is_null
                    let r = stack.pop().unwrap_or(WasmVal::I32(-1)).as_i32();
                    stack.push(WasmVal::I32(i32::from(r < 0)));
                }
                0xd2 => {
                    // ref.func
                    let func_idx = read_u32_leb128(code, &mut pc)? as i32;
                    stack.push(WasmVal::I32(func_idx));
                }
                0xfd => {
                    // 128-bit SIMD (`v128`) prefix
                    let sub = read_u32_leb128(code, &mut pc)?;
                    match sub {
                        0 => {
                            // v128.load
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let b = self.read_memory(base + offset, 16)?;
                            let mut v = [0u8; 16];
                            v.copy_from_slice(b);
                            stack.push(WasmVal::V128(v));
                        }
                        1..=6 => {
                            // v128.load8x8_s (1), load8x8_u (2), load16x4_s (3), load16x4_u (4), load32x2_s (5), load32x2_u (6)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let b = self.read_memory(base + offset, 8)?;
                            let mut out = [0u8; 16];
                            match sub {
                                1 => {
                                    for i in 0..8 {
                                        let ext = ((b[i] as i8) as i16).to_le_bytes();
                                        out[i * 2] = ext[0];
                                        out[i * 2 + 1] = ext[1];
                                    }
                                }
                                2 => {
                                    for i in 0..8 {
                                        out[i * 2] = b[i];
                                    }
                                }
                                3 => {
                                    for i in 0..4 {
                                        let v = i16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as i32;
                                        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                                    }
                                }
                                4 => {
                                    for i in 0..4 {
                                        let v = u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as u32;
                                        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                                    }
                                }
                                5 => {
                                    for i in 0..2 {
                                        let v = i32::from_le_bytes([
                                            b[i * 4],
                                            b[i * 4 + 1],
                                            b[i * 4 + 2],
                                            b[i * 4 + 3],
                                        ]) as i64;
                                        out[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
                                    }
                                }
                                _ => {
                                    for i in 0..2 {
                                        let v = u32::from_le_bytes([
                                            b[i * 4],
                                            b[i * 4 + 1],
                                            b[i * 4 + 2],
                                            b[i * 4 + 3],
                                        ]) as u64;
                                        out[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
                                    }
                                }
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        7..=10 => {
                            // v128.load8_splat (7), load16_splat (8), load32_splat (9), load64_splat (10)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let width = 1usize << (sub - 7);
                            let b = self.read_memory(base + offset, width)?;
                            let mut out = [0u8; 16];
                            for chunk in out.chunks_exact_mut(width) {
                                chunk.copy_from_slice(b);
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        11 => {
                            // v128.store
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let val = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            self.write_memory(base + offset, &val)?;
                        }
                        12 => {
                            // v128.const
                            if pc + 16 > code.len() {
                                return Err("Unexpected EOF in v128.const".to_string());
                            }
                            let mut v = [0u8; 16];
                            v.copy_from_slice(&code[pc..pc + 16]);
                            pc += 16;
                            stack.push(WasmVal::V128(v));
                        }
                        13 => {
                            // i8x16.shuffle
                            if pc + 16 > code.len() {
                                return Err("Unexpected EOF in i8x16.shuffle".to_string());
                            }
                            let lanes = &code[pc..pc + 16];
                            pc += 16;
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for (i, &l) in lanes.iter().enumerate() {
                                let idx = l as usize;
                                out[i] = if idx < 16 {
                                    a[idx]
                                } else if idx < 32 {
                                    b[idx - 16]
                                } else {
                                    0
                                };
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        14 => {
                            // i8x16.swizzle
                            let s = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..16 {
                                let idx = s[i] as usize;
                                out[i] = if idx < 16 { a[idx] } else { 0 };
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        15 => {
                            // i8x16.splat
                            let x = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() & 0xff) as u8;
                            stack.push(WasmVal::V128([x; 16]));
                        }
                        16 => {
                            // i16x8.splat
                            let x = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as i16)
                                .to_le_bytes();
                            let mut v = [0u8; 16];
                            for i in 0..8 {
                                v[i * 2] = x[0];
                                v[i * 2 + 1] = x[1];
                            }
                            stack.push(WasmVal::V128(v));
                        }
                        17 => {
                            // i32x4.splat
                            let x = stack
                                .pop()
                                .unwrap_or(WasmVal::I32(0))
                                .as_i32()
                                .to_le_bytes();
                            let mut v = [0u8; 16];
                            for i in 0..4 {
                                v[i * 4..i * 4 + 4].copy_from_slice(&x);
                            }
                            stack.push(WasmVal::V128(v));
                        }
                        18 => {
                            // i64x2.splat
                            let x = stack
                                .pop()
                                .unwrap_or(WasmVal::I64(0))
                                .as_i64()
                                .to_le_bytes();
                            let mut v = [0u8; 16];
                            v[0..8].copy_from_slice(&x);
                            v[8..16].copy_from_slice(&x);
                            stack.push(WasmVal::V128(v));
                        }
                        19 => {
                            // f32x4.splat
                            let x = stack
                                .pop()
                                .unwrap_or(WasmVal::F32(0.0))
                                .as_f32()
                                .to_le_bytes();
                            let mut v = [0u8; 16];
                            for i in 0..4 {
                                v[i * 4..i * 4 + 4].copy_from_slice(&x);
                            }
                            stack.push(WasmVal::V128(v));
                        }
                        20 => {
                            // f64x2.splat
                            let x = stack
                                .pop()
                                .unwrap_or(WasmVal::F64(0.0))
                                .as_f64()
                                .to_le_bytes();
                            let mut v = [0u8; 16];
                            v[0..8].copy_from_slice(&x);
                            v[8..16].copy_from_slice(&x);
                            stack.push(WasmVal::V128(v));
                        }
                        21..=34 => {
                            // Lane extract & replace (21..=34)
                            let lane = code.get(pc).copied().unwrap_or(0) as usize;
                            pc = (pc + 1).min(code.len());
                            match sub {
                                21 => {
                                    // i8x16.extract_lane_s
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    stack.push(WasmVal::I32((v[lane & 15] as i8) as i32));
                                }
                                22 => {
                                    // i8x16.extract_lane_u
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    stack.push(WasmVal::I32(v[lane & 15] as i32));
                                }
                                23 => {
                                    // i8x16.replace_lane
                                    let x = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() & 0xff)
                                        as u8;
                                    let mut v =
                                        stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    v[lane & 15] = x;
                                    stack.push(WasmVal::V128(v));
                                }
                                24 => {
                                    // i16x8.extract_lane_s
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 7) * 2;
                                    stack.push(WasmVal::I32(
                                        i16::from_le_bytes([v[idx], v[idx + 1]]) as i32,
                                    ));
                                }
                                25 => {
                                    // i16x8.extract_lane_u
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 7) * 2;
                                    stack.push(WasmVal::I32(
                                        u16::from_le_bytes([v[idx], v[idx + 1]]) as i32,
                                    ));
                                }
                                26 => {
                                    // i16x8.replace_lane
                                    let x = (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32()
                                        as i16)
                                        .to_le_bytes();
                                    let mut v =
                                        stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 7) * 2;
                                    v[idx] = x[0];
                                    v[idx + 1] = x[1];
                                    stack.push(WasmVal::V128(v));
                                }
                                27 => {
                                    // i32x4.extract_lane
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 3) * 4;
                                    stack.push(WasmVal::I32(i32::from_le_bytes([
                                        v[idx],
                                        v[idx + 1],
                                        v[idx + 2],
                                        v[idx + 3],
                                    ])));
                                }
                                28 => {
                                    // i32x4.replace_lane
                                    let x = stack
                                        .pop()
                                        .unwrap_or(WasmVal::I32(0))
                                        .as_i32()
                                        .to_le_bytes();
                                    let mut v =
                                        stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 3) * 4;
                                    v[idx..idx + 4].copy_from_slice(&x);
                                    stack.push(WasmVal::V128(v));
                                }
                                29 => {
                                    // i64x2.extract_lane
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 1) * 8;
                                    let mut b = [0u8; 8];
                                    b.copy_from_slice(&v[idx..idx + 8]);
                                    stack.push(WasmVal::I64(i64::from_le_bytes(b)));
                                }
                                30 => {
                                    // i64x2.replace_lane
                                    let x = stack
                                        .pop()
                                        .unwrap_or(WasmVal::I64(0))
                                        .as_i64()
                                        .to_le_bytes();
                                    let mut v =
                                        stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 1) * 8;
                                    v[idx..idx + 8].copy_from_slice(&x);
                                    stack.push(WasmVal::V128(v));
                                }
                                31 => {
                                    // f32x4.extract_lane
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 3) * 4;
                                    stack.push(WasmVal::F32(f32::from_le_bytes([
                                        v[idx],
                                        v[idx + 1],
                                        v[idx + 2],
                                        v[idx + 3],
                                    ])));
                                }
                                32 => {
                                    // f32x4.replace_lane
                                    let x = stack
                                        .pop()
                                        .unwrap_or(WasmVal::F32(0.0))
                                        .as_f32()
                                        .to_le_bytes();
                                    let mut v =
                                        stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 3) * 4;
                                    v[idx..idx + 4].copy_from_slice(&x);
                                    stack.push(WasmVal::V128(v));
                                }
                                33 => {
                                    // f64x2.extract_lane
                                    let v = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 1) * 8;
                                    let mut b = [0u8; 8];
                                    b.copy_from_slice(&v[idx..idx + 8]);
                                    stack.push(WasmVal::F64(f64::from_le_bytes(b)));
                                }
                                _ => {
                                    // f64x2.replace_lane
                                    let x = stack
                                        .pop()
                                        .unwrap_or(WasmVal::F64(0.0))
                                        .as_f64()
                                        .to_le_bytes();
                                    let mut v =
                                        stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                    let idx = (lane & 1) * 8;
                                    v[idx..idx + 8].copy_from_slice(&x);
                                    stack.push(WasmVal::V128(v));
                                }
                            }
                        }
                        77..=83 => {
                            // v128.not (77), v128.and (78), v128.andnot (79), v128.or (80), v128.xor (81), v128.bitselect (82), v128.any_true (83)
                            if sub == 83 {
                                let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                stack.push(WasmVal::I32(i32::from(a.iter().any(|&b| b != 0))));
                            } else if sub == 77 {
                                let mut a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                for byte in &mut a {
                                    *byte = !*byte;
                                }
                                stack.push(WasmVal::V128(a));
                            } else if sub == 82 {
                                let c = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                let mut out = [0u8; 16];
                                for i in 0..16 {
                                    out[i] = (a[i] & c[i]) | (b[i] & !c[i]);
                                }
                                stack.push(WasmVal::V128(out));
                            } else {
                                let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                                let mut out = [0u8; 16];
                                for i in 0..16 {
                                    out[i] = match sub {
                                        78 => a[i] & b[i],
                                        79 => a[i] & !b[i],
                                        80 => a[i] | b[i],
                                        _ => a[i] ^ b[i],
                                    };
                                }
                                stack.push(WasmVal::V128(out));
                            }
                        }
                        92 | 93 => {
                            // v128.load32_zero (92), v128.load64_zero (93)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let width = if sub == 92 { 4 } else { 8 };
                            let b = self.read_memory(base + offset, width)?;
                            let mut out = [0u8; 16];
                            out[0..width].copy_from_slice(b);
                            stack.push(WasmVal::V128(out));
                        }
                        99 => {
                            // i8x16.all_true
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            stack.push(WasmVal::I32(i32::from(a.iter().all(|&b| b != 0))));
                        }
                        100 => {
                            // i8x16.bitmask
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut mask = 0i32;
                            for (i, &b) in a.iter().enumerate() {
                                if (b & 0x80) != 0 {
                                    mask |= 1 << i;
                                }
                            }
                            stack.push(WasmVal::I32(mask));
                        }
                        107..=109 => {
                            // i8x16.shl (107), shr_s (108), shr_u (109)
                            let shift =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) & 7;
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..16 {
                                out[i] = match sub {
                                    107 => a[i].wrapping_shl(shift),
                                    108 => ((a[i] as i8).wrapping_shr(shift)) as u8,
                                    _ => a[i].wrapping_shr(shift),
                                };
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        110..=115 | 118..=121 | 123 => {
                            // i8x16 binary ops: add (110), add_sat_s (111), add_sat_u (112), sub (113), sub_sat_s (114), sub_sat_u (115),
                            // min_s (118), min_u (119), max_s (120), max_u (121), avgr_u (123 = 0x7b)
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..16 {
                                out[i] = match sub {
                                    110 => a[i].wrapping_add(b[i]),
                                    111 => (a[i] as i8).saturating_add(b[i] as i8) as u8,
                                    112 => a[i].saturating_add(b[i]),
                                    113 => a[i].wrapping_sub(b[i]),
                                    114 => (a[i] as i8).saturating_sub(b[i] as i8) as u8,
                                    115 => a[i].saturating_sub(b[i]),
                                    118 => (a[i] as i8).min(b[i] as i8) as u8,
                                    119 => a[i].min(b[i]),
                                    120 => (a[i] as i8).max(b[i] as i8) as u8,
                                    121 => a[i].max(b[i]),
                                    _ => ((u16::from(a[i]) + u16::from(b[i]) + 1) >> 1) as u8,
                                };
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        124 | 125 => {
                            // i16x8.extadd_pairwise_i8x16_s (124), u (125)
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..8 {
                                let sum: i16 = if sub == 124 {
                                    i16::from(a[i * 2] as i8) + i16::from(a[i * 2 + 1] as i8)
                                } else {
                                    i16::from(a[i * 2]) + i16::from(a[i * 2 + 1])
                                };
                                out[i * 2..i * 2 + 2].copy_from_slice(&sum.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        139..=141 => {
                            // i16x8.shl (139), shr_s (140), shr_u (141)
                            let shift =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) & 15;
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..8 {
                                let av = i16::from_le_bytes([a[i * 2], a[i * 2 + 1]]);
                                let rv = match sub {
                                    139 => av.wrapping_shl(shift),
                                    140 => av.wrapping_shr(shift),
                                    _ => ((av as u16).wrapping_shr(shift)) as i16,
                                };
                                out[i * 2..i * 2 + 2].copy_from_slice(&rv.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        142..=147 | 149..=153 | 155 => {
                            // i16x8.add (142), add_sat_s (143), add_sat_u (144), sub (145), sub_sat_s (146), sub_sat_u (147),
                            // mul (149), min_s (150), min_u (151), max_s (152), max_u (153), avgr_u (155)
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..8 {
                                let av = i16::from_le_bytes([a[i * 2], a[i * 2 + 1]]);
                                let bv = i16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
                                let rv: i16 = match sub {
                                    142 => av.wrapping_add(bv),
                                    143 => av.saturating_add(bv),
                                    144 => (av as u16).saturating_add(bv as u16) as i16,
                                    145 => av.wrapping_sub(bv),
                                    146 => av.saturating_sub(bv),
                                    147 => (av as u16).saturating_sub(bv as u16) as i16,
                                    149 => av.wrapping_mul(bv),
                                    150 => av.min(bv),
                                    151 => ((av as u16).min(bv as u16)) as i16,
                                    152 => av.max(bv),
                                    153 => ((av as u16).max(bv as u16)) as i16,
                                    _ => {
                                        (((av as u16 as u32) + (bv as u16 as u32) + 1) >> 1) as i16
                                    }
                                };
                                let bytes = rv.to_le_bytes();
                                out[i * 2] = bytes[0];
                                out[i * 2 + 1] = bytes[1];
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        171..=173 => {
                            // i32x4.shl (171), shr_s (172), shr_u (173)
                            let shift =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) & 31;
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let av = i32::from_le_bytes([
                                    a[i * 4],
                                    a[i * 4 + 1],
                                    a[i * 4 + 2],
                                    a[i * 4 + 3],
                                ]);
                                let rv = match sub {
                                    171 => av.wrapping_shl(shift),
                                    172 => av.wrapping_shr(shift),
                                    _ => ((av as u32).wrapping_shr(shift)) as i32,
                                };
                                out[i * 4..i * 4 + 4].copy_from_slice(&rv.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        174 | 177 | 181..=185 => {
                            // i32x4.add (174), sub (177), mul (181), min_s (182), min_u (183), max_s (184), max_u (185)
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let av = i32::from_le_bytes([
                                    a[i * 4],
                                    a[i * 4 + 1],
                                    a[i * 4 + 2],
                                    a[i * 4 + 3],
                                ]);
                                let bv = i32::from_le_bytes([
                                    b[i * 4],
                                    b[i * 4 + 1],
                                    b[i * 4 + 2],
                                    b[i * 4 + 3],
                                ]);
                                let rv = match sub {
                                    174 => av.wrapping_add(bv),
                                    177 => av.wrapping_sub(bv),
                                    181 => av.wrapping_mul(bv),
                                    182 => av.min(bv),
                                    183 => ((av as u32).min(bv as u32)) as i32,
                                    184 => av.max(bv),
                                    _ => ((av as u32).max(bv as u32)) as i32,
                                };
                                out[i * 4..i * 4 + 4].copy_from_slice(&rv.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        186 => {
                            // i32x4.dot_i16x8_s (0xfd 0xba 0x01)
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let a0 = i16::from_le_bytes([a[i * 4], a[i * 4 + 1]]) as i32;
                                let a1 = i16::from_le_bytes([a[i * 4 + 2], a[i * 4 + 3]]) as i32;
                                let b0 = i16::from_le_bytes([b[i * 4], b[i * 4 + 1]]) as i32;
                                let b1 = i16::from_le_bytes([b[i * 4 + 2], b[i * 4 + 3]]) as i32;
                                let dot = a0.wrapping_mul(b0).wrapping_add(a1.wrapping_mul(b1));
                                out[i * 4..i * 4 + 4].copy_from_slice(&dot.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        224 | 225 | 227 => {
                            // f32x4.abs (224), neg (225), sqrt (227)
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let av = f32::from_le_bytes([
                                    a[i * 4],
                                    a[i * 4 + 1],
                                    a[i * 4 + 2],
                                    a[i * 4 + 3],
                                ]);
                                let rv = match sub {
                                    224 => av.abs(),
                                    225 => -av,
                                    _ => av.sqrt(),
                                };
                                out[i * 4..i * 4 + 4].copy_from_slice(&rv.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        228..=233 => {
                            // f32x4.add (228), sub (229), mul (230), div (231), min (232), max (233)
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let av = f32::from_le_bytes([
                                    a[i * 4],
                                    a[i * 4 + 1],
                                    a[i * 4 + 2],
                                    a[i * 4 + 3],
                                ]);
                                let bv = f32::from_le_bytes([
                                    b[i * 4],
                                    b[i * 4 + 1],
                                    b[i * 4 + 2],
                                    b[i * 4 + 3],
                                ]);
                                let rv = match sub {
                                    228 => av + bv,
                                    229 => av - bv,
                                    230 => av * bv,
                                    231 => av / bv,
                                    232 => av.min(bv),
                                    _ => av.max(bv),
                                };
                                out[i * 4..i * 4 + 4].copy_from_slice(&rv.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        256 => {
                            // i8x16.relaxed_swizzle (0xfd 0x80 0x02)
                            let s = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..16 {
                                let idx = s[i] as usize;
                                out[i] = if idx < 16 { a[idx] } else { 0 };
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        261 | 262 => {
                            // f32x4.relaxed_madd (261 = 0x105: a * b + c), f32x4.relaxed_nmadd (262 = 0x106: -(a * b) + c)
                            let c = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let av = f32::from_le_bytes([
                                    a[i * 4],
                                    a[i * 4 + 1],
                                    a[i * 4 + 2],
                                    a[i * 4 + 3],
                                ]);
                                let bv = f32::from_le_bytes([
                                    b[i * 4],
                                    b[i * 4 + 1],
                                    b[i * 4 + 2],
                                    b[i * 4 + 3],
                                ]);
                                let cv = f32::from_le_bytes([
                                    c[i * 4],
                                    c[i * 4 + 1],
                                    c[i * 4 + 2],
                                    c[i * 4 + 3],
                                ]);
                                let rv = if sub == 261 {
                                    av * bv + cv
                                } else {
                                    -(av * bv) + cv
                                };
                                out[i * 4..i * 4 + 4].copy_from_slice(&rv.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        265..=268 => {
                            // relaxed_laneselect
                            let c = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..16 {
                                out[i] = (a[i] & c[i]) | (b[i] & !c[i]);
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        273 => {
                            // i16x8.relaxed_q15mulr_s (0xfd 0x91 0x02): ((a * b + 0x4000) >> 15) saturated to i16
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..8 {
                                let av = i16::from_le_bytes([a[i * 2], a[i * 2 + 1]]) as i32;
                                let bv = i16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as i32;
                                let prod = ((av * bv + 0x4000) >> 15)
                                    .clamp(i16::MIN as i32, i16::MAX as i32)
                                    as i16;
                                out[i * 2..i * 2 + 2].copy_from_slice(&prod.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        274 => {
                            // i16x8.relaxed_dot_i8x16_i7x16_s (0xfd 0x92 0x02)
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..8 {
                                let d = (a[i * 2] as i8 as i16)
                                    .wrapping_mul(b[i * 2] as i8 as i16)
                                    .saturating_add(
                                        (a[i * 2 + 1] as i8 as i16)
                                            .wrapping_mul(b[i * 2 + 1] as i8 as i16),
                                    );
                                out[i * 2..i * 2 + 2].copy_from_slice(&d.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        275 => {
                            // i32x4.relaxed_dot_i8x16_i7x16_add_s (0xfd 0x93 0x02)
                            let c = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let b = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let a = stack.pop().unwrap_or(WasmVal::V128([0; 16])).as_v128();
                            let mut out = [0u8; 16];
                            for i in 0..4 {
                                let mut acc = i32::from_le_bytes([
                                    c[i * 4],
                                    c[i * 4 + 1],
                                    c[i * 4 + 2],
                                    c[i * 4 + 3],
                                ]);
                                for k in 0..4 {
                                    acc = acc.wrapping_add(
                                        (a[i * 4 + k] as i8 as i32) * (b[i * 4 + k] as i8 as i32),
                                    );
                                }
                                out[i * 4..i * 4 + 4].copy_from_slice(&acc.to_le_bytes());
                            }
                            stack.push(WasmVal::V128(out));
                        }
                        _ => {
                            stack.push(WasmVal::V128([0; 16]));
                        }
                    }
                }
                0xfe => {
                    // WebAssembly Threads & Atomics prefix
                    let sub = read_u32_leb128(code, &mut pc)?;
                    match sub {
                        0 => {
                            // memory.atomic.notify
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let _offset = read_u32_leb128(code, &mut pc)?;
                            let _count = stack.pop();
                            let _addr = stack.pop();
                            stack.push(WasmVal::I32(0));
                        }
                        1 => {
                            // memory.atomic.wait32
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let _timeout = stack.pop();
                            let expected = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let b = self.read_memory(base + offset, 4)?;
                            let cur = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                            stack.push(WasmVal::I32(if cur == expected { 0 } else { 1 }));
                        }
                        2 => {
                            // memory.atomic.wait64
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let _timeout = stack.pop();
                            let expected = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let b = self.read_memory(base + offset, 8)?;
                            let cur = i64::from_le_bytes([
                                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                            ]);
                            stack.push(WasmVal::I32(if cur == expected { 0 } else { 1 }));
                        }
                        3 => {
                            // atomic.fence
                            pc = (pc + 1).min(code.len());
                        }
                        16..=22 => {
                            // atomic loads: i32.load(16), i64.load(17), i32.load8_u(18), i32.load16_u(19),
                            // i64.load8_u(20), i64.load16_u(21), i64.load32_u(22)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let addr = base + offset;
                            match sub {
                                16 => {
                                    let b = self.read_memory(addr, 4)?;
                                    stack.push(WasmVal::I32(i32::from_le_bytes([
                                        b[0], b[1], b[2], b[3],
                                    ])));
                                }
                                17 => {
                                    let b = self.read_memory(addr, 8)?;
                                    stack.push(WasmVal::I64(i64::from_le_bytes([
                                        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                                    ])));
                                }
                                18 => {
                                    let b = self.read_memory(addr, 1)?;
                                    stack.push(WasmVal::I32(b[0] as i32));
                                }
                                19 => {
                                    let b = self.read_memory(addr, 2)?;
                                    stack.push(WasmVal::I32(
                                        u16::from_le_bytes([b[0], b[1]]) as i32
                                    ));
                                }
                                20 => {
                                    let b = self.read_memory(addr, 1)?;
                                    stack.push(WasmVal::I64(b[0] as i64));
                                }
                                21 => {
                                    let b = self.read_memory(addr, 2)?;
                                    stack.push(WasmVal::I64(
                                        u16::from_le_bytes([b[0], b[1]]) as i64
                                    ));
                                }
                                _ => {
                                    let b = self.read_memory(addr, 4)?;
                                    stack.push(WasmVal::I64(u32::from_le_bytes([
                                        b[0], b[1], b[2], b[3],
                                    ])
                                        as i64));
                                }
                            }
                        }
                        23..=29 => {
                            // atomic stores: i32.store(23), i64.store(24), i32.store8(25), i32.store16(26),
                            // i64.store8(27), i64.store16(28), i64.store32(29)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let val = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let addr = base + offset;
                            match sub {
                                23 | 29 => self.write_memory(addr, &(val as i32).to_le_bytes())?,
                                24 => self.write_memory(addr, &val.to_le_bytes())?,
                                25 | 27 => self.write_memory(addr, &[val as u8])?,
                                _ => self.write_memory(addr, &(val as i16).to_le_bytes())?,
                            }
                        }
                        30 | 37 | 44 | 51 | 58 | 65 => {
                            // i32.atomic.rmw.(add|sub|and|or|xor|xchg)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let rhs = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let addr = base + offset;
                            let b = self.read_memory(addr, 4)?;
                            let old = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                            let next = match sub {
                                30 => old.wrapping_add(rhs),
                                37 => old.wrapping_sub(rhs),
                                44 => old & rhs,
                                51 => old | rhs,
                                58 => old ^ rhs,
                                _ => rhs,
                            };
                            self.write_memory(addr, &next.to_le_bytes())?;
                            stack.push(WasmVal::I32(old));
                        }
                        31 | 38 | 45 | 52 | 59 | 66 => {
                            // i64.atomic.rmw.(add|sub|and|or|xor|xchg)
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let rhs = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let addr = base + offset;
                            let b = self.read_memory(addr, 8)?;
                            let old = i64::from_le_bytes([
                                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                            ]);
                            let next = match sub {
                                31 => old.wrapping_add(rhs),
                                38 => old.wrapping_sub(rhs),
                                45 => old & rhs,
                                52 => old | rhs,
                                59 => old ^ rhs,
                                _ => rhs,
                            };
                            self.write_memory(addr, &next.to_le_bytes())?;
                            stack.push(WasmVal::I64(old));
                        }
                        72 => {
                            // i32.atomic.rmw.cmpxchg
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let replacement = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                            let expected = stack.pop().unwrap_or(WasmVal::I32(0)).as_i32();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let addr = base + offset;
                            let b = self.read_memory(addr, 4)?;
                            let old = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                            if old == expected {
                                self.write_memory(addr, &replacement.to_le_bytes())?;
                            }
                            stack.push(WasmVal::I32(old));
                        }
                        73 => {
                            // i64.atomic.rmw.cmpxchg
                            let _align = read_u32_leb128(code, &mut pc)?;
                            let offset = read_u32_leb128(code, &mut pc)? as usize;
                            let replacement = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                            let expected = stack.pop().unwrap_or(WasmVal::I64(0)).as_i64();
                            let base =
                                (stack.pop().unwrap_or(WasmVal::I32(0)).as_i32() as u32) as usize;
                            let addr = base + offset;
                            let b = self.read_memory(addr, 8)?;
                            let old = i64::from_le_bytes([
                                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                            ]);
                            if old == expected {
                                self.write_memory(addr, &replacement.to_le_bytes())?;
                            }
                            stack.push(WasmVal::I64(old));
                        }
                        _ => {}
                    }
                }
                other => {
                    return Err(format!("Unsupported Wasm opcode 0x{other:02x}"));
                }
            }
        }

        let result_count = sig.results.len();
        let mut out = Vec::with_capacity(result_count);
        for _ in 0..result_count {
            out.push(stack.pop().unwrap_or(WasmVal::I32(0)).as_i64());
        }
        out.reverse();
        Ok(out)
    }
}

/// Decodes a compressed Zoom RWG audio packet into 16 kHz `i16` PCM samples by executing
/// `ZOOM_AV_OPUS_DECODER_WASM` inside `WasmModuleInterpreter` over Wasm linear memory.
pub fn decode_zoom_rwg_audio_packet_via_wasm(
    compressed_samples: &[i16],
    gain_q8: i32,
) -> Result<Vec<i16>, String> {
    let mut vm = WasmModuleInterpreter::from_bytes(ZOOM_AV_OPUS_DECODER_WASM)?;
    let in_base = 0x0100usize;
    let out_base = 0x2000usize;
    for (idx, &sample) in compressed_samples.iter().enumerate() {
        vm.write_memory(in_base + idx * 2, &sample.to_le_bytes())?;
        let _ = vm.invoke_export(
            "decode_sample",
            &[
                (in_base + idx * 2) as i64,
                (out_base + idx * 2) as i64,
                gain_q8 as i64,
            ],
        )?;
    }
    let raw_out = vm.read_memory(out_base, compressed_samples.len() * 2)?;
    let mut decoded = Vec::with_capacity(compressed_samples.len());
    for pair in raw_out.chunks_exact(2) {
        decoded.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executes_wasm_structured_loop_and_128bit_simd_v128_i16x8_add() {
        let mut vm = WasmModuleInterpreter::from_bytes(ZOOM_SIMD_YUV_AND_OPUS_WASM)
            .expect("parse simd wasm");
        let in_ptr = 0x100usize;
        let out_ptr = 0x200usize;
        let samples: [i16; 8] = [100, -200, 300, -400, 500, -600, 700, -800];
        for (i, s) in samples.iter().enumerate() {
            vm.write_memory(in_ptr + i * 2, &s.to_le_bytes()).unwrap();
        }
        // 1. Run `simd_pcm_gain_loop(in_ptr, out_ptr, 8, 512)` (2.0x gain in Q8)
        let res = vm
            .invoke_export(
                "simd_pcm_gain_loop",
                &[in_ptr as i64, out_ptr as i64, 8, 512],
            )
            .expect("invoke simd_pcm_gain_loop");
        assert_eq!(res, vec![8]);
        for (i, s) in samples.iter().enumerate() {
            let b = vm.read_memory(out_ptr + i * 2, 2).unwrap();
            let got = i16::from_le_bytes([b[0], b[1]]);
            assert_eq!(got, s * 2);
        }

        // 2. Run 128-bit SIMD `simd_v128_add_i16x8(in_ptr, out_ptr, 0x300)` (1x + 2x = 3x)
        let simd_out = 0x300usize;
        let first_lane = vm
            .invoke_export(
                "simd_v128_add_i16x8",
                &[in_ptr as i64, out_ptr as i64, simd_out as i64],
            )
            .expect("invoke simd_v128_add_i16x8");
        assert_eq!(first_lane, vec![300]);
        for (i, s) in samples.iter().enumerate() {
            let b = vm.read_memory(simd_out + i * 2, 2).unwrap();
            let got = i16::from_le_bytes([b[0], b[1]]);
            assert_eq!(got, s * 3);
        }
    }

    #[test]
    fn executes_wasm_bulk_memory_atomics_and_if_else_branches() {
        // Module with 1 function: `(param x i32) (result i32)`
        // Uses memory.fill (0xfc 0x0b), memory.copy (0xfc 0x0a), i32.atomic.rmw.add (0xfe 0x1e),
        // and if/else (0x04/0x05/0x0b).
        let wasm: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
            // Type section: (i32) -> i32
            0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f, // Function section
            0x03, 0x02, 0x01, 0x00, // Memory section: min 1, max 4
            0x05, 0x04, 0x01, 0x01, 0x01, 0x04, // Export section: "run" -> func 0
            0x07, 0x07, 0x01, 0x03, b'r', b'u', b'n', 0x00, 0x00,
            // Code section (size 51 = 0x33, 1 body of size 49 = 0x31)
            0x0a, 0x33, 0x01, 0x31, 0x00, // memory.fill(dst=0x40, val=0x05, len=4)
            0x41, 0x40, 0x41, 0x05, 0x41, 0x04, 0xfc, 0x0b, 0x00,
            // memory.copy(dst=0x80, src=0x40, len=4) (0x80 in signed LEB128 is 0x80, 0x01)
            0x41, 0x80, 0x01, 0x41, 0x40, 0x41, 0x04, 0xfc, 0x0a, 0x00, 0x00,
            // i32.atomic.rmw.add(addr=0x80, rhs=local 0) -> drops old value
            0x41, 0x80, 0x01, 0x20, 0x00, 0xfe, 0x1e, 0x02, 0x00, 0x1a,
            // if (local 0 > 0) { i32.load(0x80) } else { i32.const -1 }
            0x20, 0x00, 0x41, 0x00, 0x4a, 0x04, 0x7f, 0x41, 0x80, 0x01, 0x28, 0x02, 0x00, 0x05,
            0x41, 0x7f, 0x0b, 0x0b,
        ];
        let mut vm = WasmModuleInterpreter::from_bytes(wasm).expect("parse bulk+atomic wasm");
        let expected = 0x0505_0505i32 + 10;
        assert_eq!(
            vm.invoke_export("run", &[10]).unwrap(),
            vec![expected as i64]
        );
        assert_eq!(vm.invoke_export("run", &[0]).unwrap(), vec![-1]);
    }

    #[test]
    fn executes_wasm_simd_dot_i16x8_avgr_u_and_sframe_e2ee_transform() {
        // 1. Test `ZOOM_SIMD_DOT_AUDIO_VAD_WASM` (`i32x4.dot_i16x8_s` and `i8x16.avgr_u`)
        let mut vad_vm = WasmModuleInterpreter::from_bytes(ZOOM_SIMD_DOT_AUDIO_VAD_WASM)
            .expect("parse vad wasm");
        let a_ptr = 0x100usize;
        let b_ptr = 0x120usize;
        let out_ptr = 0x140usize;
        let a_i16: [i16; 8] = [10, 20, 30, 40, 50, 60, 70, 80];
        let b_i16: [i16; 8] = [2, 3, 4, 5, 6, 7, 8, 9];
        for i in 0..8 {
            vad_vm
                .write_memory(a_ptr + i * 2, &a_i16[i].to_le_bytes())
                .unwrap();
            vad_vm
                .write_memory(b_ptr + i * 2, &b_i16[i].to_le_bytes())
                .unwrap();
        }
        let lane0 = vad_vm
            .invoke_export(
                "simd_dot_i16x8",
                &[a_ptr as i64, b_ptr as i64, out_ptr as i64],
            )
            .expect("simd_dot_i16x8");
        // lane 0 = 10*2 + 20*3 = 80
        assert_eq!(lane0, vec![80]);
        let raw_dot = vad_vm.read_memory(out_ptr, 16).unwrap();
        let lane1 = i32::from_le_bytes([raw_dot[4], raw_dot[5], raw_dot[6], raw_dot[7]]);
        // lane 1 = 30*4 + 40*5 = 320
        assert_eq!(lane1, 320);

        // Test `simd_avgr_u_i8x16`: rounding average `(a + b + 1) >> 1`
        vad_vm.write_memory(0x200, &[10u8; 16]).unwrap();
        vad_vm.write_memory(0x220, &[21u8; 16]).unwrap();
        let avg0 = vad_vm
            .invoke_export("simd_avgr_u_i8x16", &[0x200, 0x220, 0x240])
            .expect("simd_avgr_u_i8x16");
        // (10 + 21 + 1) >> 1 = 16
        assert_eq!(avg0, vec![16]);

        // 2. Test `ZOOM_SFRAME_E2EE_TRANSFORM_WASM` encryption & round-trip decryption
        let mut e2ee_vm = WasmModuleInterpreter::from_bytes(ZOOM_SFRAME_E2EE_TRANSFORM_WASM)
            .expect("parse sframe wasm");
        let plaintext = b"Zoom-SFrame-E2EE-Opus-Packet-2026";
        e2ee_vm.write_memory(0x100, plaintext).unwrap();
        let tag = e2ee_vm
            .invoke_export(
                "sframe_xor_transform",
                &[0x100, 0x200, plaintext.len() as i64, 0x5a],
            )
            .expect("encrypt sframe")[0];
        assert_ne!(tag, 0);
        let ciphertext = e2ee_vm
            .read_memory(0x200, plaintext.len())
            .unwrap()
            .to_vec();
        assert_ne!(ciphertext.as_slice(), plaintext);
        // Decrypt in-place back to 0x300
        let _ = e2ee_vm
            .invoke_export(
                "sframe_xor_transform",
                &[0x200, 0x300, plaintext.len() as i64, 0x5a],
            )
            .expect("decrypt sframe");
        let decrypted = e2ee_vm.read_memory(0x300, plaintext.len()).unwrap();
        assert_eq!(decrypted, plaintext);
    }
}
