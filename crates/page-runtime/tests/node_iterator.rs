use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn native_removal_repairs_a_live_iterator_and_js_can_resume_it() {
    let t = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<main><a></a><b><i></i></b><u></u></main>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const root = document.querySelector('main'), it = document.createNodeIterator(root);
        while (it.nextNode().localName !== 'i') {}
        it.previousNode();
    "#,
        "iterate.js",
        t,
    )
    .unwrap();
    page.with_tree_mut(|tree| {
        let branch =
            agent_browser_dom::DocumentQueries::get_elements_by_tag_name(tree, tree.root(), "b")
                .unwrap()[0];
        tree.remove(branch).unwrap();
    })
    .unwrap();
    page.evaluate(
        r#"
        const u = root.lastChild;
        if (it.referenceNode !== u || !it.pointerBeforeReferenceNode || it.nextNode() !== u)
            throw Error('lost cursor after native removal');
        const elsewhere = document.createDocumentFragment();
        elsewhere.appendChild(u);
        if (it.referenceNode !== root.firstChild || it.pointerBeforeReferenceNode || it.nextNode())
            throw Error('lost cursor after reparenting');
        root.innerHTML = '<strong></strong>';
        if (it.nextNode() !== root.firstChild) throw Error('lost cursor after replacing children');
        const attr = document.createAttribute('a'), ai = document.createNodeIterator(attr, 2);
        if (ai.nextNode() !== attr || ai.nextNode() !== null || ai.previousNode() !== attr)
            throw Error('Attr root traversal');
    "#,
        "resume.js",
        t,
    )
    .unwrap();
}
