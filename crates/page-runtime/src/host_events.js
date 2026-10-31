(() => {
    const EV_STATE = Object.getOwnPropertySymbols(new globalThis.Event('x'))[0];

    globalThis.__agentBrowserBeginHostDispatch = function(targetId, type, bubbles, cancelable, rawPath) {
        const ev = new globalThis.Event(type, { bubbles, cancelable });
        const st = ev[EV_STATE];
        const objPath = rawPath.map(id => id === 0 ? globalThis : globalThis.__agentBrowserWrapNode(id));
        st.target = targetId === 0 ? globalThis : globalThis.__agentBrowserWrapNode(targetId);
        st.path = objPath;
        st.dispatching = true;
        st.stopped = false;
        st.immediate = false;
        st.isTrusted = true;
        return ev;
    };

    globalThis.__agentBrowserStepState = function(ev) {
        const st = ev[EV_STATE];
        return [st.stopped, st.immediate, st.canceled];
    };

    globalThis.__agentBrowserInvokeHostInline = function(ev, stepTargetId, phase) {
        const st = ev[EV_STATE];
        const currentTargetObj = stepTargetId === 0 ? globalThis : globalThis.__agentBrowserWrapNode(stepTargetId);
        st.currentTarget = currentTargetObj;
        st.eventPhase = phase;
        const prop = 'on' + st.type;
        let fn = currentTargetObj[prop];
        if (typeof fn !== 'function' && currentTargetObj && typeof currentTargetObj.getAttribute === 'function') {
            const attrCode = currentTargetObj.getAttribute(prop);
            if (attrCode) {
                try {
                    fn = new Function('event', attrCode);
                } catch (_) {}
            }
        }
        if (typeof fn === 'function') {
            const ret = fn.call(currentTargetObj, ev);
            if (ret === false) ev.preventDefault();
        }
    };

    globalThis.__agentBrowserInvokeHostListener = function(ev, stepTargetId, phase, cbKey, passive) {
        const st = ev[EV_STATE];
        const currentTargetObj = stepTargetId === 0 ? globalThis : globalThis.__agentBrowserWrapNode(stepTargetId);
        st.currentTarget = currentTargetObj;
        st.eventPhase = phase;
        st.passive = Boolean(passive);
        try {
            const cb = globalThis.__agentBrowserGetCallback(cbKey);
            if (typeof cb === 'function') {
                cb.call(currentTargetObj, ev);
            } else if (cb && typeof cb.handleEvent === 'function') {
                cb.handleEvent(ev);
            }
        } finally {
            st.passive = false;
        }
    };

    globalThis.__agentBrowserEndHostDispatch = function(ev) {
        const st = ev[EV_STATE];
        st.dispatching = false;
        st.eventPhase = 0;
        st.currentTarget = null;
        st.path = [];
        return !st.canceled;
    };
})();
