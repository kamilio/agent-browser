((host, getDeclaration, setDeclaration, computedData, computedLonghands, shorthands, TypeError, DOMException) => {
    function writableDeclaration(receiver) {
        const data = getDeclaration(receiver);
        if (data.readonly) throw new DOMException('Computed style is read only', 'NoModificationAllowedError');
        return data;
    }
    const gapAlias = name => name === 'grid-gap' || name === 'grid-column-gap' || name === 'grid-row-gap'
        ? name.slice(5) : name;
    const cssName = prop => {
        prop = String(prop);
        return prop.startsWith('--') ? prop : gapAlias(prop.toLowerCase());
    };
    class CSSStyleDeclaration {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return getDeclaration(this).names().length; }
        item(index) {
            if (!arguments.length) throw new TypeError('item requires an index');
            return getDeclaration(this).names()[index >>> 0] ?? '';
        }
        [Symbol.iterator]() { return Array.prototype.values.call(this); }
        get parentRule() { return getDeclaration(this).parentRule; }
        get cssText() { return getDeclaration(this).cssText; }
        set cssText(value) { writableDeclaration(this).cssText = value; }
        getPropertyValue(prop) { return getDeclaration(this).getPropertyValue(cssName(prop)); }
        getPropertyPriority(prop) { return getDeclaration(this).getPropertyPriority(cssName(prop)); }
        setProperty(prop, value, priority) { writableDeclaration(this).setProperty(cssName(prop), value, priority); }
        removeProperty(prop) { return writableDeclaration(this).removeProperty(cssName(prop)); }
    }
    class CSSStyleProperties extends CSSStyleDeclaration {}
    for (const name of computedLonghands.concat(shorthands)) {
        const descriptor = {
            configurable: true, enumerable: true,
            get() { return getDeclaration(this).getPropertyValue(name); },
            set(v) { writableDeclaration(this).setProperty(name, v); },
        };
        Object.defineProperty(CSSStyleProperties.prototype, name, descriptor);
        const camel = name.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
        if (camel !== name) Object.defineProperty(CSSStyleProperties.prototype, camel, descriptor);
    }
    const styleIndex = p => typeof p === 'string' && p.length > 0 && p.charCodeAt(0) <= 57 &&
        String(p >>> 0) === p && p !== '4294967295';
    const declarationProxy = {
        get(t, p, receiver) {
            if (p in t) return Reflect.get(t, p, receiver);
            if (typeof p !== 'string') return;
            const d = getDeclaration(t);
            if (styleIndex(p)) return d.names()[p];
            return d.getPropertyValue(host.stylePropertyName(p));
        },
        has(t, p) {
            if (styleIndex(p)) return +p < getDeclaration(t).names().length;
            return host.hasStyleProperty(t, p);
        },
        set(t, p, value, receiver) {
            if (styleIndex(p)) return false;
            if (p in t || typeof p !== 'string') return Reflect.set(t, p, value, receiver);
            const d = getDeclaration(t);
            if (d.readonly && !host.hasStyleProperty(t, p)) return Reflect.set(t, p, value, receiver);
            writableDeclaration(t).setProperty(host.stylePropertyName(p), value);
            return true;
        },
        ownKeys(t) {
            return getDeclaration(t).names().map((_, i) => String(i)).concat(Reflect.ownKeys(t));
        },
        getOwnPropertyDescriptor(t, p) {
            if (styleIndex(p)) {
                const value = getDeclaration(t).names()[p];
                if (value !== undefined) return { value, writable: false, enumerable: true, configurable: true };
            }
            return Reflect.getOwnPropertyDescriptor(t, p);
        },
        defineProperty(t, p, descriptor) {
            return !styleIndex(p) && Reflect.defineProperty(t, p, descriptor);
        },
        deleteProperty(t, p) {
            return styleIndex(p) ? +p >= getDeclaration(t).names().length : Reflect.deleteProperty(t, p);
        },
        preventExtensions() { return false; },
    };
    const computedProxy = {
        ...declarationProxy,
        set(t, p, value, receiver) {
            // CSS named setters run in the caller realm. IDL attributes such as
            // cssText and explicit methods instead use their function's realm.
            if (typeof p === 'string' && !p.startsWith('--') && host.cssSupports(host.stylePropertyName(p), 'inherit'))
                throw host.readOnlyStyleException(host.bindingCallerWindow());
            return declarationProxy.set(t, p, value, receiver);
        },
    };
    function declarationObject(data) {
        const target = Object.create(CSSStyleProperties.prototype);
        const proxy = new Proxy(target, data.readonly ? computedProxy : declarationProxy);
        setDeclaration(target, data);
        setDeclaration(proxy, data);
        return proxy;
    }

    function getComputedStyle(element, pseudo) {
        'use strict';
        const create = this == null || this === globalThis ? declarationObject : host.computedStyleFactory(this);
        if (!create) throw new TypeError('Expected a Window');
        if (!element || typeof element.getBoundingClientRect !== 'function') throw new TypeError('Expected an Element');
        if (pseudo != null) pseudo = String(pseudo);
        if (pseudo?.startsWith(':')) {
            pseudo = host.cssomPseudo(pseudo);
            if (!pseudo) element = null;
        } else pseudo = null;
        return create(computedData(element, pseudo));
    }
    Object.defineProperty(getComputedStyle, 'length', {value: 1});
    return {CSSStyleDeclaration, CSSStyleProperties, getComputedStyle, declarationObject, declarationProxy, styleIndex};
})
