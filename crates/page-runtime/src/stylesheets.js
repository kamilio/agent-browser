{
    const data = new WeakMap(), sheets = new WeakMap(), key = Symbol();
    const error = name => new DOMException(name, name);
    const indices = /^(?:0|[1-9]\d*)$/;
    function indexed(target, values) {
        const list = new Proxy(target, {
            get(t, p, receiver) {
                return typeof p === 'string' && indices.test(p) ? values()[p] : Reflect.get(t, p, receiver);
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
    class StyleSheetList {
        constructor(token, root) {
            if (token !== key) throw new TypeError('Illegal constructor');
            let revision, entries;
            return indexed(this, () => {
                const current = host.treeRevision();
                if (current !== revision) {
                    entries = Array.from(root.querySelectorAll('style')).filter(el => el.getRootNode() === root)
                        .map(el => el.sheet).filter(Boolean);
                    revision = current;
                }
                return entries;
            });
        }
        get length() { return data.get(this)().length; }
        item(index) { return data.get(this)()[index >>> 0] ?? null; }
        [Symbol.iterator]() { return data.get(this)().values(); }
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
            canonical && s.type === 1 ? host.serializeDeclarationBlock(s.body) : s.body;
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
                removeAttribute: () => updateField(this, 'body', ''),
            });
        }
    }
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
    class CSSMediaRule extends CSSConditionRule {}
    class CSSSupportsRule extends CSSConditionRule {}
    class CSSLayerBlockRule extends CSSGroupingRule { get name() { return data.get(this).condition; } }

    function ruleList(owner) {
        const s = data.get(owner);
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
                    case 'font-face': type = 5; break;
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
        if (s.owner) host.editInlineSheet(s.id, s.generation, s.children.map(r => serializeRule(r, false)).join('\n'));
    }
    function updateField(rule, name, value) {
        const s = data.get(rule), old = s[name];
        s[name] = value;
        try { publish(rule.parentStyleSheet); } catch(e) { s[name] = old; throw e; }
    }
    function insert(owner, text, index) {
        text = `${text}`;
        index >>>= 0;
        const s = data.get(owner), group = owner instanceof CSSRule;
        if (index > s.children.length) throw error('IndexSizeError');
        const sheet = group ? owner.parentStyleSheet : owner;
        const [rule] = parseRules(text, sheet, group ? owner : null, true, 0);
        s.children.splice(index, 0, rule);
        try { publish(sheet); } catch(e) { s.children.splice(index, 1); throw e; }
        return index;
    }
    function remove(owner, index) {
        index >>>= 0;
        const s = data.get(owner);
        if (index >= s.children.length) throw error('IndexSizeError');
        const [rule] = s.children.splice(index, 1);
        try { publish(owner instanceof CSSRule ? owner.parentStyleSheet : owner); }
        catch(e) { s.children.splice(index, 0, rule); throw e; }
        data.get(rule).sheet = data.get(rule).parent = null;
    }
    class CSSStyleSheet {
        constructor(options = {}) { data.set(this, {owner:null, disabled:!!options?.disabled, children:[]}); }
        get disabled() { return data.get(this).disabled; }
        set disabled(value) {
            const s = data.get(this);
            s.disabled = !!value;
            if (s.owner) host.disableInlineSheet(s.id, s.generation, s.disabled);
        }
        get ownerNode() {
            const s = data.get(this);
            return s.owner && host.inlineSheetGeneration(s.id) === s.generation ? s.owner : null;
        }
        get title() { return this.ownerNode?.getAttribute('title') || null; }
        get ownerRule() { return null; }
        get parentStyleSheet() { return null; }
        get href() { return null; }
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
        CSSMediaRule, CSSSupportsRule, CSSLayerBlockRule, CSSStyleSheet, StyleSheetList});
    Object.defineProperty(HTMLStyleElement.prototype, 'sheet', {
        configurable:true, get() {
            const id = host.rangeNodeId(this), generation = host.inlineSheetGeneration(id);
            if (generation == null) return null;
            let sheet = sheets.get(this);
            if (sheet && data.get(sheet).generation === generation) return sheet;
            sheet = new CSSStyleSheet();
            const s = data.get(sheet);
            Object.assign(s, {owner:this, id, generation});
            s.children = parseRules(host.getContent(id, 'getChildText'), sheet, null, false, 0);
            sheets.set(this, sheet);
            return sheet;
        }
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
