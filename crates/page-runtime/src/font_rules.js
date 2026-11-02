((host, CSSRule, data, updateField) => {
    const descriptorName = k => k === 'font-width' ? 'font-stretch' : k;
    class CSSFontFaceDescriptors extends CSSStyleDeclaration {}
    Object.defineProperty(CSSFontFaceDescriptors.prototype, Symbol.toStringTag, {value:'CSSFontFaceDescriptors', configurable:true});
    for (const name of ['src','font-family','font-style','font-weight','font-stretch','font-width','size-adjust',
        'unicode-range','font-feature-settings','font-variation-settings','font-display','ascent-override',
        'descent-override','line-gap-override','font-named-instance','font-language-override']) {
        const attr = {enumerable:true, configurable:true,
            get() { return this.getPropertyValue(name); }, set(value) { this.setProperty(name, value); }};
        Object.defineProperty(CSSFontFaceDescriptors.prototype, name, attr);
        const camel = name.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
        if (camel !== name) Object.defineProperty(CSSFontFaceDescriptors.prototype, camel, attr);
    }
    class CSSFontFaceRule extends CSSRule {
        get style() {
            const state = data.get(this);
            if (state.style) return state.style;
            const rule = this;
            function parse(text) {
                const values = new Map();
                for (let [name, raw, important] of host.parseDeclarations(text)) {
                    if (important) continue;
                    name = descriptorName(name);
                    const value = host.fontDescriptor(name, raw);
                    if (value != null) values.set(name, value);
                }
                return values;
            }
            let values = parse(state.body);
            const text = () => Array.from(values, ([k,v]) => k + ': ' + v + ';').join(' ');
            const publish = () => updateField(rule, 'body', text());
            return state.style = host.bindFontDescriptors({
                parentRule:rule, names:() => Array.from(values.keys()),
                get cssText() { return text(); },
                set cssText(v) { values = parse(String(v ?? '')); publish(); },
                getPropertyValue(k) { return values.get(descriptorName(k)) ?? ''; },
                getPropertyPriority() { return ''; },
                setProperty(k, v, priority) {
                    k = descriptorName(k);
                    v = String(v ?? '');
                    if (!v) { this.removeProperty(k); return; }
                    if (priority != null && String(priority)) return;
                    const value = host.fontDescriptor(k, v);
                    if (value != null && values.get(k) !== value) {
                        values.set(k, value);
                        publish();
                    }
                },
                removeProperty(k) {
                    k = descriptorName(k);
                    const old = values.get(k) ?? '';
                    if (values.delete(k)) publish();
                    return old;
                },
            }, CSSFontFaceDescriptors.prototype);
        }
        set style(value) { this.style.cssText = value; }
    }
    Object.defineProperty(CSSFontFaceRule.prototype, Symbol.toStringTag, {value:'CSSFontFaceRule', configurable:true});
    return {CSSFontFaceRule, CSSFontFaceDescriptors};
})
