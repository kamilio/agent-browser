    // The receiver pulls one chunk at a time. Only the port carries chunks and errors.
    const transferStream = (() => {
        const {ReadableStream, WritableStream, TransformStream, MessageChannel, DOMException, Promise} = globalThis;
        const call = fn => Function.prototype.call.bind(fn);
        const getter = (proto, key) => call(Object.getOwnPropertyDescriptor(proto, key).get);
        const readableLocked = getter(ReadableStream.prototype, 'locked');
        const writableLocked = getter(WritableStream.prototype, 'locked');
        const readable = getter(TransformStream.prototype, 'readable');
        const writable = getter(TransformStream.prototype, 'writable');
        const pipe = call(ReadableStream.prototype.pipeTo);
        const then = call(Promise.prototype.then);
        const post = call(MessagePort.prototype.postMessage), close = call(MessagePort.prototype.close);
        const enqueue = call(ReadableStreamDefaultController.prototype.enqueue);
        const end = call(ReadableStreamDefaultController.prototype.close);
        const readError = call(ReadableStreamDefaultController.prototype.error);
        const writeError = call(WritableStreamDefaultController.prototype.error);
        function listen(port, receive) {
            const state = portGet(port);
            state.receive = receive;
            state.started = true;
        }
        function sendError(port, reason) {
            try { post(port, {type:'error', value:reason}); }
            catch (error) {
                post(port, {type:'error', value:new DOMException('Cannot clone stream error', 'DataCloneError')});
                throw error;
            } finally { close(port); }
        }
        function receiveStream(port) {
            let pulled, ended = false;
            return new ReadableStream({
                start(controller) {
                    listen(port, data => {
                        if (ended) return;
                        if (data.type === 'chunk') enqueue(controller, data.value);
                        else {
                            ended = true;
                            if (data.type === 'close') end(controller);
                            else readError(controller, data.value);
                            close(port);
                        }
                        if (pulled) { pulled(); pulled = undefined; }
                    });
                },
                pull() {
                    post(port, {type:'pull'});
                    return new Promise(resolve => { pulled = resolve; });
                },
                cancel(reason) {
                    ended = true;
                    if (pulled) { pulled(); pulled = undefined; }
                    sendError(port, reason);
                }
            }, {highWaterMark:0});
        }
        function sendStream(port) {
            let resume, failed = false, failure;
            const pressure = () => new Promise(resolve => { resume = resolve; });
            let ready = pressure();
            return new WritableStream({
                start(controller) {
                    listen(port, data => {
                        if (data.type === 'error') {
                            failed = true;
                            failure = data.value;
                            writeError(controller, failure);
                            close(port);
                        }
                        resume();
                    });
                },
                async write(chunk) {
                    await ready;
                    if (failed) throw failure;
                    ready = pressure();
                    try { post(port, {type:'chunk', value:chunk}); }
                    catch (error) { sendError(port, error); throw error; }
                },
                close() { post(port, {type:'close'}); close(port); },
                abort(reason) { sendError(port, reason); }
            });
        }
        function move(stream, kind) {
            const {port1, port2} = new MessageChannel();
            if (kind === 'readable') {
                then(pipe(stream, sendStream(port1)), undefined, () => {});
                return receiveStream(port2);
            }
            then(pipe(receiveStream(port1), stream), undefined, () => {});
            return sendStream(port2);
        }
        return stream => {
            const kind = host.streamKind(stream);
            const r = kind === 'transform' ? readable(stream) : kind === 'readable' ? stream : null;
            const w = kind === 'transform' ? writable(stream) : kind === 'writable' ? stream : null;
            if ((r && readableLocked(r)) || (w && writableLocked(w)))
                throw new DOMException('Cannot transfer a locked stream', 'DataCloneError');
            if (kind === 'transform') return host.transferredTransform(move(r,'readable'), move(w,'writable'));
            return move(stream, kind);
        };
    })();
