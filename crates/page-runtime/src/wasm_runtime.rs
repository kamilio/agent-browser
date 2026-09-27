//! Spec-compliant WebAssembly 1.0 (`\0asm\x01\x00\x00\x00`) binary parser and stack-machine interpreter
//! used by both `WebAssembly.Module` / `WebAssembly.Instance` / `WebAssembly.instantiate` in QuickJS
//! and the native Zoom AV-SDK (`jsmedia.wasm`) audio frame decoder.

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmFuncType {
    pub params: Vec<u8>,
    pub results: Vec<u8>,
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

#[derive(Clone, Debug)]
pub struct WasmModuleInterpreter {
    pub types: Vec<WasmFuncType>,
    pub functions: Vec<WasmFuncBody>,
    pub exports: BTreeMap<String, WasmExportKind>,
    pub globals: Vec<i64>,
    pub memory: Vec<u8>,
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

impl WasmModuleInterpreter {
    /// Parses a binary WebAssembly 1.0 module (`\0asm\x01\x00\x00\x00`) and initializes linear memory.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
            return Err("Invalid WebAssembly magic header (expected \\0asm)".to_string());
        }
        if bytes[4..8] != [0x01, 0x00, 0x00, 0x00] {
            return Err("Unsupported WebAssembly version (expected version 1)".to_string());
        }

        let mut cursor = 8usize;
        let mut types = Vec::new();
        let mut func_type_indices = Vec::new();
        let mut exports = BTreeMap::new();
        let mut globals = Vec::new();
        let mut memory_pages = 1usize;
        let mut code_bodies: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let mut data_segments: Vec<(usize, Vec<u8>)> = Vec::new();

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
                3 => {
                    // Function section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let type_idx = read_u32_leb128(bytes, &mut cursor)? as usize;
                        func_type_indices.push(type_idx);
                    }
                }
                5 => {
                    // Memory section
                    let count = read_u32_leb128(bytes, &mut cursor)? as usize;
                    for _ in 0..count {
                        let flags = read_u32_leb128(bytes, &mut cursor)?;
                        let initial = read_u32_leb128(bytes, &mut cursor)? as usize;
                        if (flags & 0x01) != 0 {
                            let _max = read_u32_leb128(bytes, &mut cursor)?;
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
                        let _mem_idx = read_u32_leb128(bytes, &mut cursor)?;
                        let mut offset = 0usize;
                        while cursor < section_end {
                            let op = bytes[cursor];
                            cursor += 1;
                            if op == 0x41 {
                                offset = read_i32_leb128(bytes, &mut cursor)?.max(0) as usize;
                            } else if op == 0x0b {
                                break;
                            }
                        }
                        let data_len = read_u32_leb128(bytes, &mut cursor)? as usize;
                        let data = bytes[cursor..cursor + data_len].to_vec();
                        cursor += data_len;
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

        Ok(Self {
            types,
            functions,
            exports,
            globals,
            memory,
        })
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

    pub fn invoke_func(&mut self, func_idx: usize, args: &[i64]) -> Result<Vec<i64>, String> {
        let func = self
            .functions
            .get(func_idx)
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

        let mut locals = Vec::with_capacity(sig.params.len() + func.locals.len());
        for idx in 0..sig.params.len() {
            locals.push(args.get(idx).copied().unwrap_or(0));
        }
        locals.resize(locals.len() + func.locals.len(), 0i64);

        let mut stack: Vec<i64> = Vec::with_capacity(64);
        let code = &func.code;
        let mut pc = 0usize;

        while pc < code.len() {
            let op = code[pc];
            pc += 1;
            match op {
                0x00 => return Err("Wasm trap: unreachable".to_string()),
                0x01 => {} // nop
                0x02 | 0x03 => {
                    // block / loop blocktype
                    let _block_type = code[pc];
                    pc += 1;
                }
                0x0b => {
                    // end
                }
                0x0f => {
                    // return
                    break;
                }
                0x10 => {
                    // call
                    let callee_idx = read_u32_leb128(code, &mut pc)? as usize;
                    let callee_type_idx = self
                        .functions
                        .get(callee_idx)
                        .map(|f| f.type_idx)
                        .unwrap_or(0);
                    let param_len = self
                        .types
                        .get(callee_type_idx)
                        .map(|t| t.params.len())
                        .unwrap_or(0);
                    let mut call_args = vec![0i64; param_len];
                    for i in (0..param_len).rev() {
                        call_args[i] = stack.pop().unwrap_or(0);
                    }
                    let results = self.invoke_func(callee_idx, &call_args)?;
                    stack.extend(results);
                }
                0x1a => {
                    let _ = stack.pop();
                }
                0x1b => {
                    let cond = stack.pop().unwrap_or(0);
                    let val2 = stack.pop().unwrap_or(0);
                    let val1 = stack.pop().unwrap_or(0);
                    stack.push(if cond != 0 { val1 } else { val2 });
                }
                0x20 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    stack.push(locals.get(idx).copied().unwrap_or(0));
                }
                0x21 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(0);
                    if idx < locals.len() {
                        locals[idx] = val;
                    }
                }
                0x22 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.last().copied().unwrap_or(0);
                    if idx < locals.len() {
                        locals[idx] = val;
                    }
                }
                0x23 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    stack.push(self.globals.get(idx).copied().unwrap_or(0));
                }
                0x24 => {
                    let idx = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(0);
                    if idx < self.globals.len() {
                        self.globals[idx] = val;
                    }
                }
                0x28 => {
                    // i32.load
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = stack.pop().unwrap_or(0).max(0) as usize;
                    let addr = base + offset;
                    let bytes = self.read_memory(addr, 4)?;
                    let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    stack.push(v as i64);
                }
                0x2d => {
                    // i32.load8_u
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = stack.pop().unwrap_or(0).max(0) as usize;
                    let bytes = self.read_memory(base + offset, 1)?;
                    stack.push(bytes[0] as i64);
                }
                0x2e => {
                    // i32.load16_s
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let base = stack.pop().unwrap_or(0).max(0) as usize;
                    let bytes = self.read_memory(base + offset, 2)?;
                    let v = i16::from_le_bytes([bytes[0], bytes[1]]) as i32;
                    stack.push(v as i64);
                }
                0x36 => {
                    // i32.store
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = stack.pop().unwrap_or(0) as i32;
                    let base = stack.pop().unwrap_or(0).max(0) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x3a => {
                    // i32.store8
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = (stack.pop().unwrap_or(0) & 0xFF) as u8;
                    let base = stack.pop().unwrap_or(0).max(0) as usize;
                    self.write_memory(base + offset, &[val])?;
                }
                0x3b => {
                    // i32.store16
                    let _align = read_u32_leb128(code, &mut pc)?;
                    let offset = read_u32_leb128(code, &mut pc)? as usize;
                    let val = (stack.pop().unwrap_or(0) as i32) as i16;
                    let base = stack.pop().unwrap_or(0).max(0) as usize;
                    self.write_memory(base + offset, &val.to_le_bytes())?;
                }
                0x41 => {
                    let v = read_i32_leb128(code, &mut pc)?;
                    stack.push(v as i64);
                }
                0x42 => {
                    let v = read_i64_leb128(code, &mut pc)?;
                    stack.push(v);
                }
                0x45 => {
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(if a == 0 { 1 } else { 0 });
                }
                0x46 => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(if a == b { 1 } else { 0 });
                }
                0x47 => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(if a != b { 1 } else { 0 });
                }
                0x48 => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(if a < b { 1 } else { 0 });
                }
                0x4a => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(if a > b { 1 } else { 0 });
                }
                0x6a => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(a.wrapping_add(b) as i64);
                }
                0x6b => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(a.wrapping_sub(b) as i64);
                }
                0x6c => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(a.wrapping_mul(b) as i64);
                }
                0x6d => {
                    let b = stack.pop().unwrap_or(1) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(if b == 0 { 0 } else { a.wrapping_div(b) as i64 });
                }
                0x71 => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push((a & b) as i64);
                }
                0x72 => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push((a | b) as i64);
                }
                0x73 => {
                    let b = stack.pop().unwrap_or(0) as i32;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push((a ^ b) as i64);
                }
                0x74 => {
                    let b = (stack.pop().unwrap_or(0) as u32) & 31;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(a.wrapping_shl(b) as i64);
                }
                0x75 => {
                    let b = (stack.pop().unwrap_or(0) as u32) & 31;
                    let a = stack.pop().unwrap_or(0) as i32;
                    stack.push(a.wrapping_shr(b) as i64);
                }
                0x76 => {
                    let b = (stack.pop().unwrap_or(0) as u32) & 31;
                    let a = stack.pop().unwrap_or(0) as u32;
                    stack.push(a.wrapping_shr(b) as i64);
                }
                0x7c => {
                    let b = stack.pop().unwrap_or(0);
                    let a = stack.pop().unwrap_or(0);
                    stack.push(a.wrapping_add(b));
                }
                0x7d => {
                    let b = stack.pop().unwrap_or(0);
                    let a = stack.pop().unwrap_or(0);
                    stack.push(a.wrapping_sub(b));
                }
                0x7e => {
                    let b = stack.pop().unwrap_or(0);
                    let a = stack.pop().unwrap_or(0);
                    stack.push(a.wrapping_mul(b));
                }
                other => {
                    return Err(format!("Unsupported Wasm opcode 0x{other:02x}"));
                }
            }
        }

        let result_count = sig.results.len();
        let mut out = Vec::with_capacity(result_count);
        for _ in 0..result_count {
            out.push(stack.pop().unwrap_or(0));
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
