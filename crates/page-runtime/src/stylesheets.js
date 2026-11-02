{
    const data = new WeakMap(), sheets = new WeakMap(), key = Symbol();
    const error = name => new DOMException(name, name);
    const wrapSheetOwner = globalThis.__agentBrowserWrapNode;
    const indices = /^(?:0|[1-9]\d*)$/;
    function indexed(target, values, sheetOwners = false) {
        const list = new Proxy(target, {
            get(t, p, receiver) {
                if (typeof p !== 'string' || !indices.test(p)) return Reflect.get(t, p, receiver);
                const item = values()[p];
                return sheetOwners && item ? item.sheet : item;
            },
            has(t, p) {
                return p in t || typeof p === 'string' && indices.test(p) && +p < values().length;
            },
            set(t, p, value, receiver) {
                return !(typeof p === 'string' && indices.test(p)) && Reflect.set(t, p, value, receiver);
            },
        });
        data.set(list, values);
        return list;
    }
    class CSSRuleList {
        constructor(token, rules) {
            if (token !== key) throw new TypeError('Illegal constructor');
            return indexed(this, () => rules);
        }
        get length() { return data.get(this)().length; }
        item(index) { return data.get(this)()[index >>> 0] ?? null; }
        [Symbol.iterator]() { return data.get(this)().values(); }
    }
    const mediaOwners = new WeakMap();
    function mediaValues(owner) {
        const s = data.get(owner);
        const raw = s.owner ? host.sheetMedia(s.id, s.generation) : null;
        if (raw != null && raw !== s.mediaSource) {
            s.mediaSource = raw;
            s.queries = host.parseMedia(raw);
        }
        return s.queries ??= host.parseMedia(s.mediaSource ?? '');
    }
    function writeMedia(list, queries) {
        const owner = mediaOwners.get(list), s = data.get(owner), text = queries.join(', ');
        if (s.owner) host.setSheetMedia(s.id, s.generation, text);
        if (owner instanceof CSSMediaRule) updateField(owner, 'condition', text);
        s.queries = queries;
        s.mediaSource = text;
    }
    class MediaList {
        constructor(token, owner) {
            if (token !== key) throw new TypeError('Illegal constructor');
            const list = indexed(this, () => mediaValues(owner));
            mediaOwners.set(list, owner);
            return list;
        }
        get length() { return data.get(this)().length; }
        item(index) {
            if (!arguments.length) throw new TypeError('item requires an index');
            return data.get(this)()[index >>> 0] ?? null;
        }
        [Symbol.iterator]() { return data.get(this)().values(); }
        get mediaText() { return data.get(this)().join(', '); }
        set mediaText(value) { writeMedia(this, host.parseMedia(value === null ? '' : `${value}`)); }
        toString() { return this.mediaText; }
        appendMedium(value) {
            if (!arguments.length) throw new TypeError('appendMedium requires a query');
            const next = host.parseMedia(`${value}`), old = data.get(this)();
            if (next.length === 1 && !old.includes(next[0])) writeMedia(this, [...old, next[0]]);
        }
        deleteMedium(value) {
            if (!arguments.length) throw new TypeError('deleteMedium requires a query');
            const next = host.parseMedia(`${value}`), old = data.get(this)();
            if (next.length !== 1) return;
            if (!old.includes(next[0])) throw error('NotFoundError');
            writeMedia(this, old.filter(q => q !== next[0]));
        }
    }
    class StyleSheetList {
        constructor(token, root) {
            if (token !== key) throw new TypeError('Illegal constructor');
            let revision, entries;
            return indexed(this, () => {
                const current = host.treeRevision();
                if (current !== revision) {
                    const owners = root instanceof Document
                        ? host.documentSheetOwners(host.rangeNodeId(root)).map(wrapSheetOwner)
                        : Array.from(root.querySelectorAll('style, link')).filter(el => el.sheet);
                    entries = owners.filter(el => el.getRootNode() === root);
                    revision = current;
                }
                return entries;
            }, true);
        }
        get length() { return data.get(this)().length; }
        item(index) { return data.get(this)()[index >>> 0]?.sheet ?? null; }
        *[Symbol.iterator]() { for (const owner of data.get(this)()) yield owner.sheet; }
    }

    class CSSRule {
        constructor(token, state) {
            if (token !== key) throw new TypeError('Illegal constructor');
            data.set(this, state);
        }
        get type() { return data.get(this).type; }
        get parentRule() { return data.get(this).parent; }
        get parentStyleSheet() {
            const s = data.get(this);
            return s.parent ? s.parent.parentStyleSheet : s.sheet;
        }
        get cssText() { return serializeRule(this, true); }
    }
    function serializeRule(rule, canonical) {
        const s = data.get(rule);
        const body = s.children ? s.children.map(r => serializeRule(r, canonical)).join('\n') :
            canonical && s.type === 5 ? rule.style.cssText :
            canonical && s.type === 1 ? host.serializeDeclarationBlock(rule.style.cssText) : s.body;
        if (s.type === 4) {
            if (!canonical) return '@media ' + s.condition + ' {' + body + '}';
            const rules = body ? '  ' + body.replaceAll('\n', '\n  ') + '\n' : '';
            return '@media ' + s.condition + ' {\n' + rules + '}';
        }
        return body === undefined ? s.head + ';' : s.head + ' {' + (body ? ' ' + body.trim() + ' ' : ' ') + '}';
    }
    const types = {STYLE_RULE:1, IMPORT_RULE:3, MEDIA_RULE:4, FONT_FACE_RULE:5, PAGE_RULE:6,
        KEYFRAMES_RULE:7, KEYFRAME_RULE:8, NAMESPACE_RULE:10, SUPPORTS_RULE:12};
    for (const [k, v] of Object.entries(types)) {
        Object.defineProperty(CSSRule, k, {value:v, enumerable:true});
        Object.defineProperty(CSSRule.prototype, k, {value:v, enumerable:true});
    }
    class CSSStyleRule extends CSSRule {
        get selectorText() { return data.get(this).head; }
        set selectorText(v) {
            v = `${v}`.trim();
            if (host.validStyleSelector(v)) updateField(this, 'head', v);
        }
        get style() {
            const s = data.get(this);
            return s.style ??= host.createStyleDeclaration({
                getAttribute: () => s.body,
                setAttribute: (_, v) => updateField(this, 'body', v),
            }, this);
        }
    }
    let fontInterfaces;
    function fontRules() {
        return fontInterfaces ??= host.fontRuleFactory()(host, CSSRule, data, updateField);
    }
    let loadingInterfaces;
    function fontLoading() {
        return loadingInterfaces ??= host.fontLoadingFactory()(host);
    }
    for (const name of ['CSSFontFaceRule','CSSFontFaceDescriptors','FontFace','FontFaceSet','FontFaceSetLoadEvent']) {
        Object.defineProperty(globalThis, name, {configurable:true,
            get() { return (name.startsWith('CSS') ? fontRules() : fontLoading())[name]; },
            set(value) { Object.defineProperty(globalThis, name, {value, configurable:true, writable:true}); }
        });
    }
    host.workerFontInterfaces = url => fontLoading().worker(url);
    host.registerFontUpdate(() => fontLoading().updateDocument(document));
    Object.defineProperty(Document.prototype, 'fonts', {configurable:true, enumerable:true,
        get() { return fontLoading().documentFonts(this); }
    });
    class CSSGroupingRule extends CSSRule {
        get cssRules() { return ruleList(this); }
        insertRule(rule, index = 0) {
            if (!arguments.length) throw new TypeError('insertRule requires a rule');
            return insert(this, rule, index);
        }
        deleteRule(index) {
            if (!arguments.length) throw new TypeError('deleteRule requires an index');
            remove(this, index);
        }
    }
    class CSSConditionRule extends CSSGroupingRule {
        get conditionText() { return data.get(this).condition; }
    }
    class CSSMediaRule extends CSSConditionRule {
        get media() { return data.get(this).media ??= new MediaList(key, this); }
        set media(value) { this.media.mediaText = value; }
    }
    class CSSSupportsRule extends CSSConditionRule {}
    class CSSLayerBlockRule extends CSSGroupingRule { get name() { return data.get(this).condition; } }

    function ruleState(owner) {
        const s = data.get(owner);
        if (s.opaque) throw error('SecurityError');
        if (s.source !== undefined) {
            s.children = parseRules(s.source, owner, null, false, 0);
            s.source = undefined;
        }
        return s;
    }
    function ruleList(owner) {
        const s = ruleState(owner);
        return s.list ??= new CSSRuleList(key, s.children);
    }
    function parseRules(text, sheet, parent, single, depth) {
        if (depth > 64) throw error('QuotaExceededError');
        const blocks = host.cssRuleBlocks(text), rules = [];
        if (single && blocks.length !== 1) throw error('SyntaxError');
        for (const [head, body] of blocks) {
            let cls = CSSRule, type, condition;
            if (head.startsWith('@')) {
                const [, name, rest] = /^@([-\w]+)([\s\S]*)$/.exec(head) || [];
                condition = rest?.trim();
                switch (name?.toLowerCase()) {
                    case 'media': cls = CSSMediaRule; type = 4; break;
                    case 'supports': cls = CSSSupportsRule; type = 12; break;
                    case 'layer': cls = body === undefined ? CSSRule : CSSLayerBlockRule; type = 0; break;
                    case 'font-face': if (!condition) { cls = fontRules().CSSFontFaceRule; type = 5; } break;
                    case 'keyframes': type = 7; break;
                    case 'page': type = 6; break;
                    case 'import': if (body === undefined) type = 3; break;
                    case 'namespace': if (body === undefined) type = 10; break;
                }
                if (body === undefined && ![0,3,10].includes(type)) type = undefined;
                if (parent && (type === 3 || type === 10) || type === 3 && !data.get(sheet)?.owner) {
                    if (single) throw error(parent ? 'HierarchyRequestError' : 'SyntaxError');
                    continue;
                }
            } else if (body !== undefined && host.validStyleSelector(head)) {
                cls = CSSStyleRule;
                type = 1;
            }
            if (type === undefined) {
                if (single) throw error('SyntaxError');
                continue;
            }
            const s = {head, body, type, condition, parent, sheet:parent ? null : sheet};
            if (type === 4) {
                s.queries = host.parseMedia(condition);
                s.condition = s.queries.join(', ');
            }
            const rule = new cls(key, s);
            if (rule instanceof CSSGroupingRule) {
                s.children = parseRules(body, sheet, rule, false, depth + 1);
                s.body = undefined;
            }
            rules.push(rule);
        }
        return rules;
    }
    function publish(sheet) {
        if (!sheet) return;
        const s = data.get(sheet);
        if (s.owner) host.editSheet(s.id, s.generation, s.children.map(r => serializeRule(r, false)).join('\n'));
    }
    function updateField(rule, name, value) {
        const s = data.get(rule), old = s[name];
        s[name] = value;
        try { publish(rule.parentStyleSheet); } catch(e) { s[name] = old; throw e; }
    }
    function insert(owner, text, index) {
        text = `${text}`;
        index >>>= 0;
        const s = ruleState(owner), group = owner instanceof CSSRule;
        if (index > s.children.length) throw error('IndexSizeError');
        const sheet = group ? owner.parentStyleSheet : owner;
        const [rule] = parseRules(text, sheet, group ? owner : null, true, 0);
        s.children.splice(index, 0, rule);
        try { publish(sheet); } catch(e) { s.children.splice(index, 1); throw e; }
        return index;
    }
    function remove(owner, index) {
        index >>>= 0;
        const s = ruleState(owner);
        if (index >= s.children.length) throw error('IndexSizeError');
        const [rule] = s.children.splice(index, 1);
        try { publish(owner instanceof CSSRule ? owner.parentStyleSheet : owner); }
        catch(e) { s.children.splice(index, 0, rule); throw e; }
        data.get(rule).sheet = data.get(rule).parent = null;
    }
    class CSSStyleSheet {
        constructor(options = {}) {
            data.set(this, {owner:null, disabled:!!options?.disabled, children:[], mediaSource:String(options?.media ?? '')});
        }
        get media() { return data.get(this).media ??= new MediaList(key, this); }
        set media(value) { this.media.mediaText = value; }
        get disabled() { return data.get(this).disabled; }
        set disabled(value) {
            const s = data.get(this);
            s.disabled = !!value;
            if (s.owner) host.disableSheet(s.id, s.generation, s.disabled);
        }
        get ownerNode() {
            const s = data.get(this);
            return s.owner && host.sheetGeneration(s.id) === s.generation ? s.owner : null;
        }
        get title() { return this.ownerNode?.getAttribute('title') || null; }
        get ownerRule() { return null; }
        get parentStyleSheet() { return null; }
        get href() { return data.get(this).href ?? null; }
        get type() { return 'text/css'; }
        get cssRules() { return ruleList(this); }
        get rules() { return this.cssRules; }
        insertRule(rule, index = 0) {
            if (!arguments.length) throw new TypeError('insertRule requires a rule');
            return insert(this, rule, index);
        }
        deleteRule(index) {
            if (!arguments.length) throw new TypeError('deleteRule requires an index');
            remove(this, index);
        }
        removeRule(index = 0) { remove(this, index); }
        addRule(selector, style, index = this.cssRules.length) {
            insert(this, `${selector} { ${style ?? ''} }`, index);
            return -1;
        }
        replaceSync(text) {
            const s = data.get(this);
            if (s.owner) throw error('NotAllowedError');
            const next = parseRules(`${text}`, this, null, false, 0);
            for (const rule of s.children) data.get(rule).sheet = null;
            s.children.length = 0;
            for (const rule of next) s.children.push(rule);
        }
        async replace(text) { this.replaceSync(text); return this; }
    }
    Object.assign(globalThis, {CSSRule, CSSStyleRule, CSSRuleList, CSSGroupingRule, CSSConditionRule,
        CSSMediaRule, CSSSupportsRule, CSSLayerBlockRule, CSSStyleSheet, StyleSheetList, MediaList});
    function associatedSheet() {
        const id = host.rangeNodeId(this), generation = host.sheetGeneration(id);
        if (generation == null) return null;
        let sheet = sheets.get(this);
        if (sheet && data.get(sheet).generation === generation) return sheet;
        const info = host.sheetData(id, generation);
        if (!info) return null;
        sheet = new CSSStyleSheet();
        Object.assign(data.get(sheet), {
            owner:this, id, generation, mediaSource:this.getAttributeNS(null, 'media') ?? '', href:info[0], opaque:info[1] == null, source:info[1],
        });
        sheets.set(this, sheet);
        return sheet;
    }
    for (const proto of [HTMLStyleElement.prototype, HTMLLinkElement.prototype]) {
        Object.defineProperty(proto, 'sheet', {configurable:true, get:associatedSheet});
    }
    Object.defineProperty(HTMLStyleElement.prototype, 'media', {
        configurable:true, get() { return this.getAttribute('media') ?? ''; },
        set(v) { this.setAttribute('media', v); }
    });
    Object.defineProperty(HTMLStyleElement.prototype, 'disabled', {
        configurable:true, get() { return this.sheet?.disabled ?? false; },
        set(v) { const sheet = this.sheet; if (sheet) sheet.disabled = v; }
    });
    const collections = new WeakMap();
    host.styleSheetList = root => {
        if (!collections.has(root)) collections.set(root, new StyleSheetList(key, root));
        return collections.get(root);
    };
    Object.defineProperty(Document.prototype, 'styleSheets', {
        configurable:true, get() {
            return host.styleSheetList(this);
        }
    });
}
