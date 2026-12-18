(max) => {
    // The page read as DOMSnapshot.captureSnapshot's columns, so the tree
    // builder and the printer that read Chrome's snapshot read this one the
    // same way. Node ids come from a page-side table (kept per window):
    // short integers that later ops look up again. Node to id only: an op
    // by ref finds its node by walking the page (REF_EL), so a read pays
    // for no id-to-node map (3,040 nodes on Firefox: ~1.6 ms).
    const T = window[Symbol.for('navigera.ids')] || (window[Symbol.for('navigera.ids')] = { next: 1, byNode: new WeakMap() });
    const idOf = (n) => {
        let id = T.byNode.get(n);
        if (id === undefined) { id = T.next++; T.byNode.set(n, id); }
        return id;
    };
    const listening = window[Symbol.for('navigera.listen')];
    // A text node's, a doctype's and a document's attribute list: one list,
    // not one per row.
    const NONE = [];
    const strings = [], index = new Map();
    const str = (s) => {
        if (s === null || s === undefined) return -1;
        s = String(s);
        let i = index.get(s);
        if (i === undefined) { i = strings.length; strings.push(s); index.set(s, i); }
        return i;
    };
    const documents = [];
    let count = 0, truncated = false;
    const rare = () => ({ index: [], value: [] });
    const flags = () => ({ index: [] });
    const walkDoc = (doc) => {
        const d = {
            documentURL: str(doc.URL), baseURL: str(doc.baseURI), title: str(doc.title),
            nodes: {
                parentIndex: [], nodeType: [], nodeName: [], nodeValue: [], backendNodeId: [], attributes: [],
                shadowRootType: rare(), inputValue: rare(), textValue: rare(), contentDocumentIndex: rare(),
                inputChecked: flags(), optionSelected: flags(), isClickable: flags(),
            },
            // Not Chrome's styles and bounds columns: a row's styles as one
            // index into a table of the distinct tuples (a page has a
            // handful), boxes only for elements' rows, four numbers each in
            // one list (page_a: 79 KB of 185 -> 40).
            layout: { nodeIndex: [], styleIndex: [], styleTable: [], boxes: [], text: [] },
        };
        documents.push(d);
        const N = d.nodes, L = d.layout;
        const tuples = new Map();
        // The last tuple read and its index: neighbours mostly share one,
        // and seven compares cost less than a key and a lookup.
        let p0 = null, p1, p2, p3, p4, p5, p6, pk = -1;
        const view = doc.defaultView || window;
        const sx = view.scrollX || 0, sy = view.scrollY || 0;
        const frames = [];
        // A stack, so a deep page can't overflow the call stack, in five
        // columns (node, parent index, rendered, the parent's text-transform,
        // the type of the shadow tree it is in): no array per node, no
        // destructuring.
        const sn = [doc], sp = [-1], ss = [true], st = ['none'], sr = [-1];
        while (sn.length) {
            const n = sn.pop(), parent = sp.pop(), shown = ss.pop(), ptt = st.pop(), tree = sr.pop();
            if (count >= max) { truncated = true; break; }
            count++;
            const i = N.parentIndex.length;
            N.parentIndex.push(parent);
            // Each node's type and value read once (a text node's value is
            // its data).
            const type = n.nodeType, value = type === 1 ? '' : n.nodeValue;
            N.nodeType.push(type);
            N.nodeName.push(str(n.nodeName));
            N.nodeValue.push(str(value));
            N.backendNodeId.push(idOf(n));
            const attrs = type === 1 ? [] : NONE;
            let rendered = false, tt = 'none';
            if (type === 1) {
                const tag = n.tagName;
                // Clickable by its attributes, told from the names the loop
                // reads anyway: the same as hasAttribute with these
                // lowercase names, which match a name in that case only.
                let byAttr = false;
                const at = n.attributes;
                for (let k = 0; k < at.length; k++) {
                    const a = at[k], name = a.name;
                    attrs.push(str(name), str(a.value));
                    if (name === 'onclick' || name === 'onmousedown' || (name === 'href' && tag === 'A')) byAttr = true;
                }
                if (tag === 'INPUT') {
                    N.inputValue.index.push(i); N.inputValue.value.push(str(n.value));
                    if (n.checked) N.inputChecked.index.push(i);
                } else if (tag === 'TEXTAREA') {
                    N.textValue.index.push(i); N.textValue.value.push(str(n.value));
                } else if (tag === 'OPTION') {
                    if (n.selected) N.optionSelected.index.push(i);
                }
                if (byAttr || (listening && listening.has(n))) N.isClickable.index.push(i);
                if (shown) {
                    const cs = view.getComputedStyle(n);
                    const display = cs.display;
                    tt = cs.textTransform;
                    rendered = display !== 'none';
                    if (rendered && display !== 'contents') {
                        const r = n.getBoundingClientRect();
                        L.nodeIndex.push(i);
                        // cursor, pointer-events, opacity, visibility,
                        // display, content, content-visibility.
                        const cursor = cs.cursor, pe = cs.pointerEvents, op = cs.opacity, vis = cs.visibility, content = cs.content, cv = cs.contentVisibility;
                        // (A serialized style value never holds U+0000.)
                        if (cursor !== p0 || pe !== p1 || op !== p2 || vis !== p3 || display !== p4 || content !== p5 || cv !== p6) {
                            const key = cursor + '\0' + pe + '\0' + op + '\0' + vis + '\0' + display + '\0' + content + '\0' + cv;
                            let k = tuples.get(key);
                            if (k === undefined) {
                                k = L.styleTable.length;
                                L.styleTable.push([str(cursor), str(pe), str(op), str(vis), str(display), str(content), str(cv)]);
                                tuples.set(key, k);
                            }
                            p0 = cursor, p1 = pe, p2 = op, p3 = vis, p4 = display, p5 = content, p6 = cv, pk = k;
                        }
                        L.styleIndex.push(pk);
                        L.boxes.push(r.left + sx, r.top + sy, r.width, r.height);
                        L.text.push(-1);
                    }
                    // A <select>'s options draw in its own box: no layout of their own.
                    if (tag === 'SELECT') rendered = false;
                }
                if ((tag === 'IFRAME' || tag === 'FRAME')) {
                    let cd = null;
                    try { cd = n.contentDocument; } catch (_) {}
                    if (cd && cd.documentElement) frames.push([i, cd]);
                }
            } else if (type === 3) {
                if (shown && value.trim()) {
                    let t = value;
                    if (ptt === 'uppercase') t = t.toUpperCase();
                    else if (ptt === 'lowercase') t = t.toLowerCase();
                    else if (ptt === 'capitalize') t = t.replace(/(^|\s)(\S)/g, (_, a, b) => a + b.toUpperCase());
                    L.nodeIndex.push(i);
                    L.styleIndex.push(-1);
                    L.text.push(str(t));
                }
            } else if (type === 9) {
                rendered = shown;
            }
            N.attributes.push(attrs);
            if (tree >= 0) { N.shadowRootType.index.push(i); N.shadowRootType.value.push(tree); }
            // Children in order, pushed last to first (siblings, not the
            // childNodes list a node would make for it), in the flat tree
            // as Chrome's snapshot lists it: a shadow host's children are
            // its shadow root's (no node for the root itself), each marked
            // with the root's type; a slot's are the nodes assigned to it,
            // else its own.
            const root = type === 1 ? n.shadowRoot : null;
            const slotted = !root && tree >= 0 && n.tagName === 'SLOT' ? n.assignedNodes() : null;
            if (root) {
                const type = str(root.mode || 'open');
                for (let c = root.lastChild; c; c = c.previousSibling) {
                    const ct = c.nodeType;
                    if (ct === 1 || ct === 3) sn.push(c), sp.push(i), ss.push(rendered), st.push(tt), sr.push(type);
                }
            } else if (slotted && slotted.length) {
                for (let k = slotted.length - 1; k >= 0; k--) {
                    const c = slotted[k], ct = c.nodeType;
                    if (ct !== 1 && ct !== 3) continue;
                    const r = c.getRootNode();
                    sn.push(c), sp.push(i), ss.push(rendered), st.push(tt), sr.push(r.nodeType === 11 && r.host ? str(r.mode || 'open') : -1);
                }
            } else {
                for (let c = n.lastChild; c; c = c.previousSibling) {
                    const ct = c.nodeType;
                    if (ct === 1 || ct === 3 || ct === 10) sn.push(c), sp.push(i), ss.push(rendered), st.push(tt), sr.push(tree);
                }
            }
        }
        return frames;
    };
    // Same-origin frames follow the page, as Chrome's snapshot lists them.
    const queue = [[null, document]];
    while (queue.length && !truncated) {
        const [owner, doc] = queue.shift();
        const di = documents.length;
        if (owner) { owner[0].contentDocumentIndex.index.push(owner[1]); owner[0].contentDocumentIndex.value.push(di); }
        const frames = walkDoc(doc);
        const nodes = documents[di].nodes;
        for (const [i, cd] of frames) queue.push([[nodes, i], cd]);
    }
    return { documents, strings, truncated };
}
