use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn node_equality_compares_structure_not_identity_or_attribute_order() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body></body>",
        "https://equality.example/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const a = document.createElement('meta'), b = document.createElement('meta');
        a.setAttribute('name', 'description'); a.setAttribute('content', 'React');
        b.setAttribute('content', 'React'); b.setAttribute('name', 'description');
        if (!a.isEqualNode(b) || !b.isEqualNode(a) || a.isSameNode(b) || !a.isSameNode(a)) throw Error('Attribute order or identity');
        if (a.isEqualNode(null) || a.isEqualNode() || a.isSameNode(null)) throw Error('Null comparison');
        let invalid = false; try { a.isEqualNode({}); } catch (e) { invalid = e instanceof TypeError; }
        if (!invalid) throw Error('Non-node accepted');
        b.setAttribute('content', 'Changed');
        if (a.isEqualNode(b)) throw Error('Different attribute values');
        const parent = document.createElement('div');
        parent.innerHTML = '<span>One</span><!--Two-->';
        const clone = parent.cloneNode(true);
        clone.expando = 42;
        if (!parent.isEqualNode(clone)) throw Error('Deep clone mismatch');
        clone.lastChild.data = 'Different';
        if (parent.isEqualNode(clone)) throw Error('Comment data ignored');
        clone.lastChild.data = 'Two';
        clone.firstChild.textContent = 'Changed';
        if (parent.isEqualNode(clone)) throw Error('Descendant text ignored');
        if (document.createTextNode('x').isEqualNode(document.createComment('x'))) throw Error('Node type ignored');
        if (document.createElement('a').isEqualNode(document.createElementNS('http://www.w3.org/2000/svg', 'a'))) throw Error('Namespace ignored');
        const input = document.createElement('input'), other = input.cloneNode(true);
        input.value = 'Live value'; input.checked = true;
        if (!input.isEqualNode(other)) throw Error('Control state affects equality');
    "#, "node-equality.js", Duration::from_secs(2)).unwrap();
}
