#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(clippy::unreadable_literal)]
#![allow(clippy::missing_safety_doc)]
#![allow(clippy::upper_case_acronyms)]
#![allow(clippy::uninlined_format_args)]
#![no_std]

use ::core::ptr;

/// Common error message for converting between C `size_t` and Rust `usize`;
pub const SIZE_T_ERROR: &str =
    "conversion between C type 'size_t' and Rust type 'usize' overflowed.";

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

#[cfg(not(feature = "bindgen"))]
include!(concat!("bindings/", bindings_env!("TARGET"), ".rs"));

#[cfg(target_pointer_width = "64")]
include!("inlines/ptr_64.rs");

#[cfg(target_pointer_width = "32")]
include!("inlines/ptr_32_nan_boxing.rs");

include!("inlines/common.rs");

#[cfg(not(feature = "bindgen"))]
extern "C" {
    pub fn JS_GetWeakSetKeys(ctx: *mut JSContext, set: JSValue) -> JSValue;
    pub fn JS_GetArrayBufferViewCloneLength(ctx: *mut JSContext, obj: JSValue) -> JSValue;
    pub fn JS_NewSharedWasmStorage(ctx: *mut JSContext, initial: u32, capacity: u32) -> JSValue;
    pub fn JS_NewSharedWasmView(ctx: *mut JSContext, owner: JSValue, len: u32) -> JSValue;
    pub fn JS_NewWasmMemoryBuffer(ctx: *mut JSContext, len: u32, previous: JSValue) -> JSValue;
    pub fn JS_InstallWasmMemoryBuffers(ctx: *mut JSContext, host: JSValue, max_pages: i32) -> ::core::ffi::c_int;
    pub fn JS_SetSupportedImportAttribute(ctx: *mut JSContext, name: *const ::core::ffi::c_char) -> ::core::ffi::c_int;
    pub fn JS_PrepareStringTimer(ctx: *mut JSContext, source: JSValue, filename: JSValue, frame_reporter: JSValue) -> JSValue;
    pub fn JS_MarkPageWindow(ctx: *mut JSContext) -> i32;
    pub fn JS_NewWindowProperties(ctx: *mut JSContext, proto: JSValue, resolve: JSValue, revision: *const u64, release: extern "C" fn(*const u64)) -> JSValue;
    pub fn JS_NewFrameWindow(ctx: *mut JSContext, fields: JSValue, accessors: JSValue, document: u64, attribute: JSValue, reporter: JSValue, prototype_factory: JSValue, page_names: JSValue) -> JSValue;
    pub fn JS_GetFrameContext(ctx: *mut JSContext, win: JSValue, document: u64) -> *mut JSContext;
    pub fn JS_SetFrameEvalReporter(ctx: *mut JSContext, win: JSValue, document: u64, reporter: JSValue) -> ::core::ffi::c_int;
    pub fn JS_GetFrameBuiltins(ctx: *mut JSContext, win: JSValue, document: u64) -> JSValue;
    pub fn JS_CompileEventHandler(ctx: *mut JSContext, input: *const ::core::ffi::c_char, len: usize, filename: *const ::core::ffi::c_char, doc: JSValue, form: JSValue, element: JSValue) -> JSValue;
    pub fn JS_GetObjectDocument(obj: JSValue) -> u64;
    pub fn JS_GetCallbackGlobal(ctx: *mut JSContext, func: JSValue) -> JSValue;
    pub fn JS_SetEvalReporter(ctx: *mut JSContext, reporter: JSValue);
    pub fn JS_SetInspectorEvalAllowed(ctx: *mut JSContext, allowed: ::core::ffi::c_int) -> ::core::ffi::c_int;
    pub fn JS_GetBindingCallerLocationOutside(ctx: *mut JSContext, module: *const ::core::ffi::c_char, line: *mut ::core::ffi::c_int, column: *mut ::core::ffi::c_int) -> JSValue;
    pub fn JS_GetBindingCallerGlobal(ctx: *mut JSContext) -> JSValue;
    pub fn JS_GetBindingCallerLocation(ctx: *mut JSContext, line: *mut ::core::ffi::c_int, column: *mut ::core::ffi::c_int) -> JSValue;
    pub fn JS_CopyErrorStack(ctx: *mut JSContext, from: JSValue, to: JSValue);
    pub fn JS_GetErrorLocation(ctx: *mut JSContext, error: JSValue, line: *mut ::core::ffi::c_int, column: *mut ::core::ffi::c_int) -> JSValue;
    pub fn JS_EnableWebModuleMap(ctx: *mut JSContext);
    pub fn JS_EvalCachedModule(ctx: *mut JSContext, name: *const ::core::ffi::c_char) -> JSValue;
    pub fn JS_SetNextScriptFetchOptions(ctx: *mut JSContext, options: JSAtom);
    pub fn JS_GetImportFetchOptions(ctx: *mut JSContext) -> JSAtom;
    pub fn JS_GetModuleRequestDataSlot(ctx: *mut JSContext) -> *mut JSValue;
}
