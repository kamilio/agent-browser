//! Native canvas font assignments and drawing-state snapshots.
use rquickjs::{Ctx, Error, Exception, JsLifetime, Object, Result, Value, qjs};
use std::ffi::CStr;

struct CanvasClass(qjs::JSClassID);
unsafe impl<'js> JsLifetime<'js> for CanvasClass {
    type Changed<'to> = Self;
}

// The first seven slots in dom.js are the saved drawing state.
type Snapshot = [qjs::JSValue; 7];
type Font = [qjs::JSValue; 2];
struct CanvasState {
    state: qjs::JSValue,
    // Stable original input, or undefined for element-relative resolution.
    source: qjs::JSValue,
    resolver: qjs::JSValue,
    node: qjs::JSValue,
    offscreen: qjs::JSValue,
    saved: *mut Snapshot,
    len: usize,
    capacity: usize,
    fonts: *mut Font,
    font_len: usize,
    font_next: usize,
}

extern "C" fn release(rt: *mut qjs::JSRuntime, object: qjs::JSValue) {
    unsafe {
        let ptr = qjs::JS_GetOpaque(object, qjs::JS_GetClassID(object)).cast::<CanvasState>();
        if ptr.is_null() {
            return;
        }
        let state = &*ptr;
        for value in [
            state.state,
            state.source,
            state.resolver,
            state.node,
            state.offscreen,
        ] {
            qjs::JS_FreeValueRT(rt, value);
        }
        for i in 0..state.len {
            for value in *state.saved.add(i) {
                qjs::JS_FreeValueRT(rt, value);
            }
        }
        for i in 0..state.font_len {
            for value in *state.fonts.add(i) {
                qjs::JS_FreeValueRT(rt, value);
            }
        }
        qjs::js_free_rt(rt, state.saved.cast());
        qjs::js_free_rt(rt, state.fonts.cast());
        qjs::js_free_rt(rt, ptr.cast());
    }
}
extern "C" fn trace(rt: *mut qjs::JSRuntime, object: qjs::JSValue, mark: qjs::JS_MarkFunc) {
    unsafe {
        let ptr = qjs::JS_GetOpaque(object, qjs::JS_GetClassID(object)).cast::<CanvasState>();
        if ptr.is_null() {
            return;
        }
        let state = &*ptr;
        for value in [
            state.state,
            state.source,
            state.resolver,
            state.node,
            state.offscreen,
        ] {
            qjs::JS_MarkValue(rt, value, mark);
        }
        for i in 0..state.len {
            for value in *state.saved.add(i) {
                qjs::JS_MarkValue(rt, value, mark);
            }
        }
        for i in 0..state.font_len {
            for value in *state.fonts.add(i) {
                qjs::JS_MarkValue(rt, value, mark);
            }
        }
    }
}

extern "C" fn create(
    ctx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: i32,
    argv: *mut qjs::JSValue,
    _magic: i32,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    unsafe {
        if argc < 4 || !qjs::JS_IsObject(*argv) || !qjs::JS_IsObject(*argv.add(1)) {
            return qjs::JS_ThrowTypeError(ctx, c"Invalid canvas state".as_ptr());
        }
        let id = qjs::JS_VALUE_GET_INT(*data) as qjs::JSClassID;
        let object = qjs::JS_NewObjectProtoClass(ctx, *argv, id);
        if qjs::JS_IsException(object) {
            return object;
        }
        let ptr =
            qjs::js_malloc(ctx, std::mem::size_of::<CanvasState>() as _).cast::<CanvasState>();
        if ptr.is_null() {
            qjs::JS_FreeValue(ctx, object);
            return qjs::JS_EXCEPTION;
        }
        ptr.write(CanvasState {
            state: qjs::JS_DupValue(ctx, *argv.add(1)),
            source: qjs::JS_UNDEFINED,
            resolver: qjs::JS_DupValue(ctx, *data.add(1)),
            node: qjs::JS_DupValue(ctx, *argv.add(2)),
            offscreen: qjs::JS_DupValue(ctx, *argv.add(3)),
            saved: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
            fonts: std::ptr::null_mut(),
            font_len: 0,
            font_next: 0,
        });
        qjs::JS_SetOpaque(object, ptr.cast());
        let font = qjs::JS_GetPropertyUint32(ctx, (*ptr).state, 0);
        (*ptr).source = qjs::JS_GetPropertyUint32(ctx, font, 4);
        qjs::JS_FreeValue(ctx, font);
        object
    }
}

extern "C" fn get_font(ctx: *mut qjs::JSContext, this: qjs::JSValue, magic: i32) -> qjs::JSValue {
    unsafe {
        let ptr = qjs::JS_GetOpaque2(ctx, this, magic as u16 as _).cast::<CanvasState>();
        if ptr.is_null() {
            return qjs::JS_EXCEPTION;
        }
        let font = qjs::JS_GetPropertyUint32(ctx, (*ptr).state, 0);
        let value = qjs::JS_GetPropertyUint32(ctx, font, 0);
        qjs::JS_FreeValue(ctx, font);
        value
    }
}

extern "C" fn set_font(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    input: qjs::JSValue,
    magic: i32,
) -> qjs::JSValue {
    unsafe {
        let ptr = qjs::JS_GetOpaque2(ctx, this, magic as u16 as _).cast::<CanvasState>();
        if ptr.is_null() {
            return qjs::JS_EXCEPTION;
        }
        // Conversion can reenter the context. Read its state only after it finishes.
        if qjs::JS_IsString(input) && qjs::JS_IsStrictEqual(ctx, input, (*ptr).source) {
            return qjs::JS_UNDEFINED;
        }
        let source = qjs::JS_ToString(ctx, input);
        if qjs::JS_IsException(source) {
            return source;
        }
        if qjs::JS_IsStrictEqual(ctx, source, (*ptr).source) {
            qjs::JS_FreeValue(ctx, source);
            return qjs::JS_UNDEFINED;
        }
        for i in 0..(*ptr).font_len {
            let entry = *(*ptr).fonts.add(((*ptr).font_next + 15 - i) % 16);
            if qjs::JS_IsStrictEqual(ctx, source, entry[0]) {
                qjs::JS_FreeValue(ctx, (*ptr).source);
                (*ptr).source = qjs::JS_DupValue(ctx, entry[0]);
                qjs::JS_FreeValue(ctx, source);
                return if qjs::JS_SetPropertyUint32(
                    ctx,
                    (*ptr).state,
                    0,
                    qjs::JS_DupValue(ctx, entry[1]),
                ) < 0
                {
                    qjs::JS_EXCEPTION
                } else {
                    qjs::JS_UNDEFINED
                };
            }
        }
        let previous = qjs::JS_GetPropertyUint32(ctx, (*ptr).state, 0);
        let mut args = [source, (*ptr).node, (*ptr).offscreen];
        let font = qjs::JS_Call(
            ctx,
            (*ptr).resolver,
            qjs::JS_UNDEFINED,
            3,
            args.as_mut_ptr(),
        );
        qjs::JS_FreeValue(ctx, source);
        if qjs::JS_IsException(font) {
            qjs::JS_FreeValue(ctx, previous);
            return font;
        }
        if !qjs::JS_IsObject(font) {
            qjs::JS_FreeValue(ctx, previous);
            qjs::JS_FreeValue(ctx, font);
            return qjs::JS_UNDEFINED;
        }
        let stable = qjs::JS_GetPropertyUint32(ctx, font, 4);
        if qjs::JS_IsString(stable) {
            if (*ptr).fonts.is_null() {
                (*ptr).fonts = qjs::js_malloc(ctx, (16 * std::mem::size_of::<Font>()) as _).cast();
                if (*ptr).fonts.is_null() {
                    qjs::JS_FreeValue(ctx, stable);
                    qjs::JS_FreeValue(ctx, previous);
                    qjs::JS_FreeValue(ctx, font);
                    return qjs::JS_EXCEPTION;
                }
            }
            if (*ptr).font_len == 16 {
                for value in *(*ptr).fonts.add((*ptr).font_next) {
                    qjs::JS_FreeValue(ctx, value);
                }
            } else {
                (*ptr).font_len += 1;
            }
            (*ptr)
                .fonts
                .add((*ptr).font_next)
                .write([stable, qjs::JS_DupValue(ctx, font)]);
            (*ptr).font_next = ((*ptr).font_next + 1) % 16;
        } else {
            qjs::JS_FreeValue(ctx, stable);
        }
        let mut same = true;
        for i in 0..4 {
            let old = qjs::JS_GetPropertyUint32(ctx, previous, i);
            let new = qjs::JS_GetPropertyUint32(ctx, font, i);
            same &= qjs::JS_IsStrictEqual(ctx, old, new);
            qjs::JS_FreeValue(ctx, old);
            qjs::JS_FreeValue(ctx, new);
        }
        qjs::JS_FreeValue(ctx, previous);
        if same {
            qjs::JS_FreeValue(ctx, font);
        } else {
            qjs::JS_FreeValue(ctx, (*ptr).source);
            (*ptr).source = qjs::JS_GetPropertyUint32(ctx, font, 4);
            if qjs::JS_SetPropertyUint32(ctx, (*ptr).state, 0, font) < 0 {
                return qjs::JS_EXCEPTION;
            }
        }
        qjs::JS_UNDEFINED
    }
}

extern "C" fn save(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    _argc: i32,
    _argv: *mut qjs::JSValue,
    magic: i32,
) -> qjs::JSValue {
    unsafe {
        let ptr = qjs::JS_GetOpaque2(ctx, this, magic as u16 as _).cast::<CanvasState>();
        if ptr.is_null() {
            return qjs::JS_EXCEPTION;
        }
        if (*ptr).len == (*ptr).capacity {
            let capacity = (*ptr).capacity.max(2) * 2;
            let Some(bytes) = capacity.checked_mul(std::mem::size_of::<Snapshot>()) else {
                return qjs::JS_ThrowOutOfMemory(ctx);
            };
            let saved = qjs::js_realloc(ctx, (*ptr).saved.cast(), bytes as _).cast::<Snapshot>();
            if saved.is_null() {
                return qjs::JS_EXCEPTION;
            }
            (*ptr).saved = saved;
            (*ptr).capacity = capacity;
        }
        let mut values = [qjs::JS_UNDEFINED; 7];
        for i in 0..7 {
            values[i] = qjs::JS_GetPropertyUint32(ctx, (*ptr).state, i as u32);
            if qjs::JS_IsException(values[i]) {
                for value in values {
                    qjs::JS_FreeValue(ctx, value);
                }
                return qjs::JS_EXCEPTION;
            }
        }
        (*ptr).saved.add((*ptr).len).write(values);
        (*ptr).len += 1;
        qjs::JS_UNDEFINED
    }
}
extern "C" fn restore(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    _argc: i32,
    _argv: *mut qjs::JSValue,
    magic: i32,
) -> qjs::JSValue {
    unsafe {
        let ptr = qjs::JS_GetOpaque2(ctx, this, magic as u16 as _).cast::<CanvasState>();
        if ptr.is_null() {
            return qjs::JS_EXCEPTION;
        }
        if (*ptr).len == 0 {
            return qjs::JS_UNDEFINED;
        }
        (*ptr).len -= 1;
        let values = *(*ptr).saved.add((*ptr).len);
        qjs::JS_FreeValue(ctx, (*ptr).source);
        (*ptr).source = qjs::JS_GetPropertyUint32(ctx, values[0], 4);
        for (i, value) in values.into_iter().enumerate() {
            if qjs::JS_SetPropertyUint32(ctx, (*ptr).state, i as u32, value) < 0 {
                for value in &values[i + 1..] {
                    qjs::JS_FreeValue(ctx, *value);
                }
                return qjs::JS_EXCEPTION;
            }
        }
        qjs::JS_UNDEFINED
    }
}
extern "C" fn clear(
    ctx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: i32,
    argv: *mut qjs::JSValue,
    magic: i32,
) -> qjs::JSValue {
    unsafe {
        let this = if argc == 0 { qjs::JS_UNDEFINED } else { *argv };
        let ptr = qjs::JS_GetOpaque2(ctx, this, magic as u16 as _).cast::<CanvasState>();
        if ptr.is_null() {
            return qjs::JS_EXCEPTION;
        }
        for i in 0..(*ptr).len {
            for value in *(*ptr).saved.add(i) {
                qjs::JS_FreeValue(ctx, value);
            }
        }
        (*ptr).len = 0;
        let font = qjs::JS_GetPropertyUint32(ctx, (*ptr).state, 0);
        qjs::JS_FreeValue(ctx, (*ptr).source);
        (*ptr).source = qjs::JS_GetPropertyUint32(ctx, font, 4);
        qjs::JS_FreeValue(ctx, font);
        qjs::JS_UNDEFINED
    }
}

pub(crate) fn install<'js>(ctx: &Ctx<'js>, host: &Object<'js>) -> Result<()> {
    let raw = ctx.as_raw().as_ptr();
    let existing = ctx.userdata::<CanvasClass>().map(|class| class.0);
    let id = if let Some(id) = existing {
        id
    } else {
        let mut id = 0;
        unsafe {
            let rt = qjs::JS_GetRuntime(raw);
            qjs::JS_NewClassID(rt, &mut id);
            let def = qjs::JSClassDef {
                class_name: c"CanvasRenderingContext2D".as_ptr(),
                finalizer: Some(release),
                gc_mark: Some(trace),
                call: None,
                exotic: std::ptr::null_mut(),
            };
            if qjs::JS_NewClass(rt, id, &def) < 0 {
                return Err(Exception::throw_message(
                    ctx,
                    "Cannot register canvas state",
                ));
            }
        }
        ctx.store_userdata(CanvasClass(id))
            .map_err(|_| Exception::throw_message(ctx, "Cannot store canvas class"))?;
        id
    };
    let resolver: Value = host.get("canvasFont")?;
    let mut data = [qjs::JS_MKVAL(qjs::JS_TAG_INT, id as i32), resolver.as_raw()];
    unsafe {
        let factory = qjs::JS_NewCFunctionData2(
            raw,
            Some(create),
            c"createCanvasContext".as_ptr(),
            4,
            0,
            2,
            data.as_mut_ptr(),
        );
        if qjs::JS_IsException(factory) {
            return Err(Error::Exception);
        }
        host.set("createCanvasContext", Value::from_raw(ctx.clone(), factory))?;
    }
    // QuickJS class IDs and native function magic arguments both occupy 16 bits.
    let callbacks: [(&str, &CStr, i32, qjs::JSCFunctionType, qjs::JSCFunctionEnum); 5] = [
        (
            "canvasFontGet",
            c"get font",
            0,
            qjs::JSCFunctionType {
                getter_magic: Some(get_font),
            },
            qjs::JSCFunctionEnum_JS_CFUNC_getter_magic,
        ),
        (
            "canvasFontSet",
            c"set font",
            1,
            qjs::JSCFunctionType {
                setter_magic: Some(set_font),
            },
            qjs::JSCFunctionEnum_JS_CFUNC_setter_magic,
        ),
        (
            "canvasSave",
            c"save",
            0,
            qjs::JSCFunctionType {
                generic_magic: Some(save),
            },
            qjs::JSCFunctionEnum_JS_CFUNC_generic_magic,
        ),
        (
            "canvasRestore",
            c"restore",
            0,
            qjs::JSCFunctionType {
                generic_magic: Some(restore),
            },
            qjs::JSCFunctionEnum_JS_CFUNC_generic_magic,
        ),
        (
            "clearCanvasState",
            c"clearCanvasState",
            1,
            qjs::JSCFunctionType {
                generic_magic: Some(clear),
            },
            qjs::JSCFunctionEnum_JS_CFUNC_generic_magic,
        ),
    ];
    for (key, name, length, callback, kind) in callbacks {
        unsafe {
            let function = qjs::JS_NewCFunction2(
                raw,
                callback.generic,
                name.as_ptr(),
                length,
                kind,
                id as i32,
            );
            if qjs::JS_IsException(function) {
                return Err(Error::Exception);
            }
            host.set(key, Value::from_raw(ctx.clone(), function))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rquickjs::{Context, Function, Persistent, Runtime};

    #[test]
    fn native_snapshots_and_font_caches_follow_gc_and_runtime_memory_limits() {
        let runtime = Runtime::new().unwrap();
        let contexts = [
            Context::full(&runtime).unwrap(),
            Context::full(&runtime).unwrap(),
        ];
        contexts[0].with(|ctx| unsafe {
            let rt = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
            // Cover the sign bit in native function magic, not only small class IDs.
            loop {
                let mut id = 0;
                qjs::JS_NewClassID(rt, &mut id);
                if id >= 0x8000 {
                    break;
                }
            }
        });
        for context in &contexts {
            context.with(|ctx| {
                let host = Object::new(ctx.clone()).unwrap();
                let resolver: Function = ctx.eval("(source)=>{const font=[source,0,20,false,source];font.owner=globalThis.current;return font}").unwrap();
                host.set("canvasFont", resolver).unwrap();
                install(&ctx, &host).unwrap();
                ctx.globals().set("host", host).unwrap();
                ctx.eval::<(), _>(
                    r#"
                    globalThis.proto={};
                    globalThis.make=()=>{
                        const state=[['10px sans-serif',0,10,false,'10px sans-serif'],
                            {},{},1,'start','alphabetic','inherit'];
                        const c=host.createCanvasContext(proto,state,0,false);
                        state[7]=c;state[1].owner=c;state[2].owner=c;globalThis.current=c;
                        host.canvasFontSet.call(c,'20px Arial');host.canvasSave.call(c);
                        host.canvasFontSet.call(c,'30px Arial');globalThis.current=null;
                        return c;
                    };
                    globalThis.one=make();
                    globalThis.saveUntilFull=()=>{
                        globalThis.saves=0;globalThis.failed=false;
                        try{for(;saves<10000;saves++)host.canvasSave.call(one)}catch(e){failed=true}
                    };
                "#,
                )
                .unwrap();
            });
        }
        let (foreign, error_type) = contexts[0].with(|ctx| {
            (
                Persistent::save(&ctx, ctx.globals().get::<_, Object>("host").unwrap()),
                Persistent::save(&ctx, ctx.globals().get::<_, Function>("TypeError").unwrap()),
            )
        });
        contexts[1].with(|ctx| {
            ctx.globals().set("foreign", foreign.restore(&ctx).unwrap()).unwrap();
            ctx.globals().set("ForeignTypeError", error_type.restore(&ctx).unwrap()).unwrap();
            ctx.eval::<(), _>(r#"
                foreign.canvasSave.call(one);foreign.canvasFontSet.call(one,'40px Arial');
                if(foreign.canvasFontGet.call(one)!=='40px Arial')throw Error('borrowed font setter');
                foreign.canvasRestore.call(one);
                if(foreign.canvasFontGet.call(one)!=='30px Arial')throw Error('borrowed restore');
                for(const method of ['canvasFontGet','canvasFontSet','canvasSave','canvasRestore']) {
                    let error;try{foreign[method].call({})}catch(e){error=e}
                    if(!(error instanceof ForeignTypeError) || error instanceof TypeError)throw Error('wrong method realm');
                }
            "#).unwrap();
        });
        runtime.run_gc();
        let before = runtime.memory_usage().memory_used_size;
        for context in &contexts {
            context.with(|ctx| {
                ctx.eval::<(), _>("globalThis.held=Array.from({length:3000},make)")
                    .unwrap();
            });
        }
        runtime.run_gc();
        let held = runtime.memory_usage().memory_used_size;
        assert!(held > before + 1_000_000);
        for context in &contexts {
            context.with(|ctx| {
                assert!(ctx.eval::<bool, _>(r#"
                    held.every(c=>Object.getPrototypeOf(c)===proto && host.canvasFontGet.call(c)==='30px Arial')
                "#).unwrap());
                ctx.eval::<(), _>(r#"
                    host.canvasRestore.call(one);
                    if(host.canvasFontGet.call(one)!=='20px Arial')throw Error('saved font lost');
                    held=null;
                "#).unwrap();
            });
        }
        runtime.run_gc();
        assert!(runtime.memory_usage().memory_used_size < held - 1_000_000);
        runtime.set_memory_limit(runtime.memory_usage().malloc_size as usize + 16 * 1024);
        contexts[0].with(|ctx| ctx.eval::<(), _>("saveUntilFull()").unwrap());
        runtime.set_memory_limit(usize::MAX);
        contexts[0].with(|ctx| {
            assert!(ctx.eval::<bool, _>("failed && saves>0 && saves<10000").unwrap());
            ctx.eval::<(), _>(r#"
                host.canvasFontSet.call(one,'40px Arial');
                for(let i=0;i<saves;i++)host.canvasRestore.call(one);
                if(host.canvasFontGet.call(one)!=='20px Arial')throw Error('failed save changed the stack');
                host.canvasRestore.call(one);
                if(host.canvasFontGet.call(one)!=='20px Arial')throw Error('empty restore changed the font');
            "#).unwrap();
        });
    }
}
