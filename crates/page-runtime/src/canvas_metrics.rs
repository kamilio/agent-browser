//! Immutable canvas measurements with native WebIDL getters.
use rquickjs::{
    Ctx, Error, Exception, JsLifetime, Object, Result, Value, atom::PredefinedAtom,
    object::Property, qjs,
};

struct MetricsClass(qjs::JSClassID);

// Class IDs belong to the QuickJS runtime, with no references into a context.
unsafe impl<'js> JsLifetime<'js> for MetricsClass {
    type Changed<'to> = Self;
}

const NAMES: [&str; 12] = [
    "width",
    "actualBoundingBoxLeft",
    "actualBoundingBoxRight",
    "fontBoundingBoxAscent",
    "fontBoundingBoxDescent",
    "actualBoundingBoxAscent",
    "actualBoundingBoxDescent",
    "emHeightAscent",
    "emHeightDescent",
    "hangingBaseline",
    "alphabeticBaseline",
    "ideographicBaseline",
];

extern "C" fn release(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    unsafe {
        let ptr = qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast::<qjs::JSValue>();
        if !ptr.is_null() {
            qjs::JS_FreeValueRT(rt, *ptr);
            qjs::js_free_rt(rt, ptr.cast());
        }
    }
}

extern "C" fn trace(rt: *mut qjs::JSRuntime, value: qjs::JSValue, mark: qjs::JS_MarkFunc) {
    unsafe {
        let ptr = qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast::<qjs::JSValue>();
        if !ptr.is_null() {
            qjs::JS_MarkValue(rt, *ptr, mark);
        }
    }
}

extern "C" fn get(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    _argc: i32,
    _argv: *mut qjs::JSValue,
    index: i32,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // Both index and class ID are installed below, never supplied by the page.
    unsafe {
        let id = qjs::JS_VALUE_GET_INT(*data) as qjs::JSClassID;
        let ptr = qjs::JS_GetOpaque2(ctx, this, id);
        if ptr.is_null() {
            return qjs::JS_EXCEPTION;
        }
        qjs::JS_GetPropertyUint32(ctx, *ptr.cast::<qjs::JSValue>(), index as u32)
    }
}

extern "C" fn construct(
    ctx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: i32,
    _argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    unsafe { qjs::JS_ThrowTypeError(ctx, c"Illegal constructor".as_ptr()) }
}

extern "C" fn create(
    ctx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: i32,
    argv: *mut qjs::JSValue,
    _magic: i32,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // dom.js never exposes or mutates these geometry arrays. Retain the
    // array for this snapshot; QuickJS traces it during GC.
    unsafe {
        if argc == 0 || !qjs::JS_IsArray(*argv) {
            return qjs::JS_ThrowTypeError(ctx, c"Invalid TextMetrics values".as_ptr());
        }
        let id = qjs::JS_VALUE_GET_INT(*data) as qjs::JSClassID;
        let object = qjs::JS_NewObjectClass(ctx, id);
        if qjs::JS_IsException(object) {
            return object;
        }
        let ptr = qjs::js_malloc(ctx, std::mem::size_of::<qjs::JSValue>() as _);
        if ptr.is_null() {
            qjs::JS_FreeValue(ctx, object);
            return qjs::JS_EXCEPTION;
        }
        ptr.cast::<qjs::JSValue>()
            .write(qjs::JS_DupValue(ctx, *argv));
        qjs::JS_SetOpaque(object, ptr);
        object
    }
}

pub(crate) fn install<'js>(ctx: &Ctx<'js>, host: &Object<'js>) -> Result<()> {
    let raw = ctx.as_raw().as_ptr();
    let existing = ctx.userdata::<MetricsClass>().map(|class| class.0);
    let id = if let Some(id) = existing {
        id
    } else {
        let mut id = 0;
        unsafe {
            let rt = qjs::JS_GetRuntime(raw);
            qjs::JS_NewClassID(rt, &mut id);
            let def = qjs::JSClassDef {
                class_name: c"TextMetrics".as_ptr(),
                finalizer: Some(release),
                gc_mark: Some(trace),
                call: None,
                exotic: std::ptr::null_mut(),
            };
            if qjs::JS_NewClass(rt, id, &def) < 0 {
                return Err(Exception::throw_message(ctx, "Cannot register TextMetrics"));
            }
        }
        ctx.store_userdata(MetricsClass(id))
            .map_err(|_| Exception::throw_message(ctx, "Cannot store TextMetrics class"))?;
        id
    };
    let prototype = Object::new(ctx.clone())?;
    prototype.prop(
        PredefinedAtom::SymbolToStringTag,
        Property::from("TextMetrics").configurable(),
    )?;
    unsafe {
        let constructor = qjs::JS_NewCFunction2(
            raw,
            Some(construct),
            c"TextMetrics".as_ptr(),
            0,
            qjs::JSCFunctionEnum_JS_CFUNC_constructor_or_func,
            0,
        );
        if qjs::JS_IsException(constructor) {
            return Err(Error::Exception);
        }
        let constructor = Value::from_raw(ctx.clone(), constructor);
        if qjs::JS_SetConstructor(raw, constructor.as_raw(), prototype.as_raw()) < 0 {
            return Err(Error::Exception);
        }
        ctx.globals().prop(
            "TextMetrics",
            Property::from(constructor).writable().configurable(),
        )?;
        for (index, name) in NAMES.iter().enumerate() {
            let key = std::ffi::CString::new(*name).unwrap();
            let getter_name = std::ffi::CString::new(format!("get {name}")).unwrap();
            let mut data = qjs::JS_MKVAL(qjs::JS_TAG_INT, id as i32);
            let getter = qjs::JS_NewCFunctionData2(
                raw,
                Some(get),
                getter_name.as_ptr(),
                0,
                index as i32,
                1,
                &mut data,
            );
            if qjs::JS_IsException(getter) {
                return Err(Error::Exception);
            }
            let atom = qjs::JS_NewAtom(raw, key.as_ptr());
            if atom == qjs::JS_ATOM_NULL {
                qjs::JS_FreeValue(raw, getter);
                return Err(Error::Exception);
            }
            let result = qjs::JS_DefinePropertyGetSet(
                raw,
                prototype.as_raw(),
                atom,
                getter,
                qjs::JS_UNDEFINED,
                (qjs::JS_PROP_ENUMERABLE | qjs::JS_PROP_CONFIGURABLE) as i32,
            );
            qjs::JS_FreeAtom(raw, atom);
            if result < 0 {
                return Err(Error::Exception);
            }
        }
        qjs::JS_SetClassProto(raw, id, qjs::JS_DupValue(raw, prototype.as_raw()));
    }
    unsafe {
        let mut data = qjs::JS_MKVAL(qjs::JS_TAG_INT, id as i32);
        let factory = qjs::JS_NewCFunctionData2(
            raw,
            Some(create),
            c"createTextMetrics".as_ptr(),
            1,
            0,
            1,
            &mut data,
        );
        if qjs::JS_IsException(factory) {
            return Err(Error::Exception);
        }
        host.set("createTextMetrics", Value::from_raw(ctx.clone(), factory))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rquickjs::{Context, Runtime};

    #[test]
    fn snapshots_survive_gc_and_contexts_keep_their_prototypes() {
        for _ in 0..3 {
            let runtime = Runtime::new().unwrap();
            let contexts = [
                Context::full(&runtime).unwrap(),
                Context::full(&runtime).unwrap(),
            ];
            for context in &contexts {
                context.with(|ctx| {
                    let host = Object::new(ctx.clone()).unwrap();
                    install(&ctx, &host).unwrap();
                    ctx.globals().set("host", host).unwrap();
                    ctx.eval::<(), _>(
                        r#"
                        for(const value of [undefined,null,{},1,new Float64Array(12)]) {
                            try{host.createTextMetrics(value);throw Error('invalid values accepted')}
                            catch(e){if(!(e instanceof TypeError))throw e}
                        }
                        const values=[17,-0,3,4,5,6,7,8,9,10,11,12];
                        globalThis.snapshot=host.createTextMetrics(values);
                        globalThis.proto=TextMetrics.prototype;

                        for(let i=0;i<20000;i++)host.createTextMetrics(values);
                    "#,
                    )
                    .unwrap();
                });
            }
            runtime.run_gc();
            for context in &contexts {
                context.with(|ctx| {
                    assert!(
                        ctx.eval::<bool, _>(
                            r#"
                        snapshot.width===17 && Object.is(snapshot.actualBoundingBoxLeft,-0) &&
                        Object.getPrototypeOf(snapshot)===proto &&
                        Object.getPrototypeOf(host.createTextMetrics(Array(12).fill(0)))===proto
                    "#
                        )
                        .unwrap()
                    );
                });
            }
            let before = runtime.memory_usage().memory_used_size;
            contexts[0].with(|ctx| ctx.eval::<(), _>(
                "globalThis.held=Array.from({length:5000},()=>{const a=Array(12).fill(0);const m=host.createTextMetrics(a);a.owner=m;return m})"
            ).unwrap());
            runtime.run_gc();
            let held = runtime.memory_usage().memory_used_size;
            assert!(held > before + 5000 * std::mem::size_of::<qjs::JSValue>() as i64);
            contexts[0].with(|ctx| ctx.eval::<(), _>("held=null").unwrap());
            runtime.run_gc();
            assert!(
                runtime.memory_usage().memory_used_size
                    < held - 5000 * std::mem::size_of::<qjs::JSValue>() as i64
            );
        }
    }
}
