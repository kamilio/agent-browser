(() => {
    const host = globalThis.__agentBrowserHostRef;
    // FileList and DataTransferItemList expose live, read-only Web IDL indices.
    const fileListEntries = new WeakMap();
    const filesOf = fileListEntries.get.bind(fileListEntries);
    const registerFiles = fileListEntries.set.bind(fileListEntries);
    function indexedList(proto, entries) {
        function index(key) {
            if (typeof key !== 'string') return -1;
            const n = key >>> 0;
            return n !== 0xffffffff && String(n) === key ? n : -1;
        }
        // Internal arrays should never consult a page-defined Array species while
        // removing an entry. The public iterator belongs to the list interface.
        Object.setPrototypeOf(entries, null);
        return new Proxy(Object.create(proto), {
            get(target, key, receiver) {
                const i = index(key);
                return i >= 0 && i < entries.length ? entries[i] : Reflect.get(target, key, receiver);
            },
            has(target, key) {
                const i = index(key);
                return (i >= 0 && i < entries.length) || Reflect.has(target, key);
            },
            getOwnPropertyDescriptor(target, key) {
                const i = index(key);
                return i >= 0 && i < entries.length
                    ? {value:entries[i], writable:false, enumerable:true, configurable:true}
                    : Reflect.getOwnPropertyDescriptor(target, key);
            },
            ownKeys(target) {
                const keys = [];
                for (let i = 0; i < entries.length; i++) keys.push(String(i));
                return keys.concat(Reflect.ownKeys(target));
            },
            defineProperty(target, key, desc) {
                return index(key) < 0 && Reflect.defineProperty(target, key, desc);
            },
            deleteProperty(target, key) {
                const i = index(key);
                return (i < 0 || i >= entries.length) && Reflect.deleteProperty(target, key);
            },
            preventExtensions() { return false; },
        });
    }
    host.indexedList = indexedList;
    class FileList {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return filesOf(this).length; }
        item(i) {
            if (!arguments.length) throw new TypeError('Missing index');
            const entries = filesOf(this), n = i >>> 0;
            return n < entries.length ? entries[n] : null;
        }
    }
    function makeFileList(entries = []) {
        const list = indexedList(FileList.prototype, entries);
        registerFiles(list, entries);
        return list;
    }
    host.makeFileList = makeFileList;
    host.fileListEntries = filesOf;
    globalThis.FileList = FileList;

    const itemRecords = new WeakMap(), itemStores = new WeakMap();
    const recordOf = itemRecords.get.bind(itemRecords), setRecord = itemRecords.set.bind(itemRecords);
    const storeOf = itemStores.get.bind(itemStores), setStore = itemStores.set.bind(itemStores);
    const pushEntry = Function.prototype.call.bind(Array.prototype.push);
    const spliceEntries = Function.prototype.call.bind(Array.prototype.splice);
    class DataTransferItem {
        constructor() { throw new TypeError('Illegal constructor'); }
        get kind() { return recordOf(this).kind; }
        get type() { return recordOf(this).type; }
        getAsFile() { const r = recordOf(this); return r.kind === 'file' ? r.data : null; }
        getAsString(callback) {
            const {kind, data} = recordOf(this);
            if (kind === 'string' && typeof callback === 'function') setTimeout(() => callback(data), 0);
        }
    }
    function stringIndex(store, type) {
        for (let i = 0; i < store.items.length; i++) {
            const r = recordOf(store.items[i]);
            if (r.kind === 'string' && r.type === type) return i;
        }
        return -1;
    }
    function addItem(store, kind, type, data) {
        const item = Object.create(DataTransferItem.prototype);
        setRecord(item, {kind, type, data});
        pushEntry(store.items, item);
        store.types = null;
        if (kind === 'file' && pushEntry(store.files, data) === 1) host.fileListChanged(store.files);
        return item;
    }
    function disableItem(r) {
        r.kind = r.type = '';
        r.data = null;
    }
    function removeItem(store, i) {
        if (i < 0 || i >= store.items.length) return;
        const r = recordOf(store.items[i]);
        let firstFileChanged = false;
        if (r.kind === 'file') {
            let fileIndex = 0;
            for (let j = 0; j < i; j++) if (recordOf(store.items[j]).kind === 'file') fileIndex++;
            spliceEntries(store.files, fileIndex, 1);
            firstFileChanged = fileIndex === 0;
        }
        spliceEntries(store.items, i, 1);
        disableItem(r);
        store.types = null;
        if (firstFileChanged) host.fileListChanged(store.files);
    }
    const asciiLower = text => text.replace(/[A-Z]/g, c => c.toLowerCase());
    class DataTransferItemList {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return storeOf(this).items.length; }
        add(data, type) {
            const store = storeOf(this);
            if (arguments.length === 1 && data && typeof data === 'object' && host.isFile(data))
                return addItem(store, 'file', data.type, data);
            if (arguments.length < 2) throw new TypeError('Expected a File or a string and type');
            const value = `${data}`, fmt = asciiLower(`${type}`);
            if (stringIndex(store, fmt) >= 0) throw new DOMException('Type already present', 'NotSupportedError');
            return addItem(store, 'string', fmt, value);
        }
        remove(index) {
            if (!arguments.length) throw new TypeError('Missing index');
            removeItem(storeOf(this), index >>> 0);
        }
        clear() {
            const store = storeOf(this);
            if (!store.items.length) return;
            for (let i = 0; i < store.items.length; i++) disableItem(recordOf(store.items[i]));
            const hadFiles = store.files.length > 0;
            store.items.length = store.files.length = 0;
            store.types = null;
            if (hadFiles) host.fileListChanged(store.files);
        }
    }
    for (const C of [FileList, DataTransferItemList]) {
        Object.defineProperty(C.prototype, Symbol.iterator, {value:Array.prototype.values, configurable:true, writable:true});
    }
    for (const C of [FileList, DataTransferItem, DataTransferItemList]) {
        Object.defineProperty(C.prototype, Symbol.toStringTag, {value:C.name, configurable:true});
    }
    globalThis.DataTransferItem = DataTransferItem;
    globalThis.DataTransferItemList = DataTransferItemList;
    function dragFormat(format) {
        const fmt = asciiLower(`${format}`).replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, '');
        if (fmt === 'text') return 'text/plain';
        if (fmt === 'url') return 'text/uri-list';
        if (fmt.startsWith('text/plain;')) return 'text/plain';
        if (fmt.startsWith('text/uri-list;')) return 'text/uri-list';
        return fmt;
    }
    globalThis.DataTransfer = class DataTransfer {
        #store = {items:[], files:[], types:null};
        #items = indexedList(DataTransferItemList.prototype, this.#store.items);
        #files = makeFileList(this.#store.files);
        constructor() {
            setStore(this.#items, this.#store);
            this.dropEffect = 'none';
            this.effectAllowed = 'none';
        }
        get files() { return this.#files; }
        get items() { return this.#items; }
        get types() {
            const store = this.#store;
            if (!store.types) {
                const types = [];
                for (let i = 0; i < store.items.length; i++) {
                    const r = recordOf(store.items[i]);
                    if (r.kind === 'string') pushEntry(types, r.type);
                }
                if (store.files.length) pushEntry(types, 'Files');
                store.types = Object.freeze(types);
            }
            return store.types;
        }
        setData(format, data) {
            if (arguments.length < 2) throw new TypeError('Missing format or data');
            const type = dragFormat(format), value = `${data}`;
            removeItem(this.#store, stringIndex(this.#store, type));
            addItem(this.#store, 'string', type, value);
        }
        getData(format) {
            if (!arguments.length) throw new TypeError('Missing format');
            const raw = `${format}`, i = stringIndex(this.#store, dragFormat(raw));
            if (i < 0) return '';
            const data = recordOf(this.#store.items[i]).data;
            if (/^[\t\n\f\r ]*url[\t\n\f\r ]*$/i.test(raw))
                return data.split(/\r\n|\r|\n/).find(line => line && line[0] !== '#') ?? '';
            return data;
        }
        clearData(format) {
            if (format !== undefined) removeItem(this.#store, stringIndex(this.#store, dragFormat(format)));
            else for (let i = this.#store.items.length - 1; i >= 0; i--)
                if (recordOf(this.#store.items[i]).kind === 'string') removeItem(this.#store, i);
        }
    };
})();
