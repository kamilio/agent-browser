(function inputTarget(doc, x, y) {
    let hit = doc.elementFromPoint(x, y);
    while (hit?._attachedShadow) {
        const inner = hit._attachedShadow.elementFromPoint(x, y);
        if (!inner || inner === hit) break;
        hit = inner;
    }
    return hit;
})
