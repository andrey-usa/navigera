"""Walk variants for experiment-70's step 2, made from src/wd/snapshot.js.

Candidates give the same answer as the walk (checked by walkab.py and
walkeq.mjs); diagnostics drop one part each to size it.

  B  nodeType read once; a text node's value read once (nodeValue, not
     nodeValue then data twice); clickable by attribute name in the
     attribute loop (no hasAttribute calls)
  C  B + attributes by getAttributeNames/getAttribute (no Attr objects);
     the Attr loop where a name has an ASCII capital or repeats
  D  B + one shared empty attribute list for non-elements; a style tuple
     equal to the previous element's reused without a key
  E  C + D
Diagnostics (not the same answer): nocs (no getComputedStyle), nobox (no
getBoundingClientRect), noattr (no attributes), noids (no id table),
notext (no text nodes).
"""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
BASE = open(os.path.join(HERE, "..", "..", "..", "src", "wd", "snapshot.js")).read().strip()


def sub(src, old, new):
    if src.count(old) != 1:
        raise SystemExit(f"variants: {old[:60]!r} found {src.count(old)} times")
    return src.replace(old, new)


def b(src):
    src = sub(src,
              "            N.nodeType.push(n.nodeType);\n"
              "            N.nodeName.push(str(n.nodeName));\n"
              "            N.nodeValue.push(str(n.nodeType === 1 ? '' : n.nodeValue));\n",
              "            const ty = n.nodeType;\n"
              "            N.nodeType.push(ty);\n"
              "            N.nodeName.push(str(n.nodeName));\n"
              "            const nv = ty === 1 ? '' : n.nodeValue;\n"
              "            N.nodeValue.push(str(nv));\n")
    src = sub(src, "            if (n.nodeType === 1) {\n", "            if (ty === 1) {\n")
    src = sub(src,
              "                for (let k = 0; k < at.length; k++) { const a = at[k]; attrs.push(str(a.name), str(a.value)); }\n"
              "                const tag = n.tagName;\n",
              "                const tag = n.tagName;\n"
              "                let click = false;\n"
              "                for (let k = 0; k < at.length; k++) {\n"
              "                    const a = at[k], an = a.name;\n"
              "                    attrs.push(str(an), str(a.value));\n"
              "                    if (an === 'onclick' || an === 'onmousedown' || (an === 'href' && tag === 'A')) click = true;\n"
              "                }\n")
    src = sub(src,
              "                if ((listening && listening.has(n)) || n.hasAttribute('onclick') || n.hasAttribute('onmousedown')\n"
              "                    || (tag === 'A' && n.hasAttribute('href'))) N.isClickable.index.push(i);\n",
              "                if (click || (listening && listening.has(n))) N.isClickable.index.push(i);\n")
    src = sub(src,
              "            } else if (n.nodeType === 3) {\n"
              "                if (shown && n.data.trim()) {\n"
              "                    let t = n.data;\n",
              "            } else if (ty === 3) {\n"
              "                if (shown && nv.trim()) {\n"
              "                    let t = nv;\n")
    src = sub(src, "            } else if (n.nodeType === 9) {\n", "            } else if (ty === 9) {\n")
    src = sub(src, "const root = n.nodeType === 1 ? n.shadowRoot : null;", "const root = ty === 1 ? n.shadowRoot : null;")
    return src


def c(src):
    # On top of b(): names, then values by name.
    src = sub(src,
              "                const at = n.attributes;\n",
              "")
    src = sub(src,
              "                for (let k = 0; k < at.length; k++) {\n"
              "                    const a = at[k], an = a.name;\n"
              "                    attrs.push(str(an), str(a.value));\n"
              "                    if (an === 'onclick' || an === 'onmousedown' || (an === 'href' && tag === 'A')) click = true;\n"
              "                }\n",
              "                // getAttribute(name) is attribute k's value unless a\n"
              "                // name repeats (namespaced) or has a capital, which an\n"
              "                // HTML element's getAttribute lowercases: those read\n"
              "                // the Attr objects.\n"
              "                const names = n.getAttributeNames(), m = names.length;\n"
              "                let byName = true;\n"
              "                for (let k = 0; k < m && byName; k++) {\n"
              "                    const an = names[k];\n"
              "                    if (CAPITAL.test(an)) byName = false;\n"
              "                    else for (let j = 0; j < k; j++) if (names[j] === an) { byName = false; break; }\n"
              "                }\n"
              "                if (byName) {\n"
              "                    for (let k = 0; k < m; k++) {\n"
              "                        const an = names[k];\n"
              "                        attrs.push(str(an), str(n.getAttribute(an)));\n"
              "                        if (an === 'onclick' || an === 'onmousedown' || (an === 'href' && tag === 'A')) click = true;\n"
              "                    }\n"
              "                } else {\n"
              "                    const at = n.attributes;\n"
              "                    for (let k = 0; k < at.length; k++) {\n"
              "                        const a = at[k], an = a.name;\n"
              "                        attrs.push(str(an), str(a.value));\n"
              "                        if (an === 'onclick' || an === 'onmousedown' || (an === 'href' && tag === 'A')) click = true;\n"
              "                    }\n"
              "                }\n")
    src = sub(src, "    const listening = window[Symbol.for('navigera.listen')];\n",
              "    const listening = window[Symbol.for('navigera.listen')];\n"
              "    const CAPITAL = /[A-Z]/;\n")
    return src


def d(src):
    # On top of b().
    src = sub(src, "    const listening = window[Symbol.for('navigera.listen')];\n",
              "    const listening = window[Symbol.for('navigera.listen')];\n"
              "    const EMPTY = [];\n")
    src = sub(src, "            const attrs = [];\n", "            const attrs = ty === 1 ? [] : EMPTY;\n")
    src = sub(src, "        const tuples = new Map();\n",
              "        const tuples = new Map();\n"
              "        let p0 = null, p1, p2, p3, p4, p5, p6, pk = -1;\n")
    src = sub(src,
              "                        const key = cursor + '\\0' + pe + '\\0' + op + '\\0' + vis + '\\0' + display + '\\0' + content + '\\0' + cv;\n"
              "                        let k = tuples.get(key);\n"
              "                        if (k === undefined) {\n"
              "                            k = L.styleTable.length;\n"
              "                            L.styleTable.push([str(cursor), str(pe), str(op), str(vis), str(display), str(content), str(cv)]);\n"
              "                            tuples.set(key, k);\n"
              "                        }\n",
              "                        let k = pk;\n"
              "                        if (cursor !== p0 || pe !== p1 || op !== p2 || vis !== p3 || display !== p4 || content !== p5 || cv !== p6) {\n"
              "                            const key = cursor + '\\0' + pe + '\\0' + op + '\\0' + vis + '\\0' + display + '\\0' + content + '\\0' + cv;\n"
              "                            k = tuples.get(key);\n"
              "                            if (k === undefined) {\n"
              "                                k = L.styleTable.length;\n"
              "                                L.styleTable.push([str(cursor), str(pe), str(op), str(vis), str(display), str(content), str(cv)]);\n"
              "                                tuples.set(key, k);\n"
              "                            }\n"
              "                            p0 = cursor, p1 = pe, p2 = op, p3 = vis, p4 = display, p5 = content, p6 = cv, pk = k;\n"
              "                        }\n")
    return src


def diag(name):
    s = BASE
    if name == "nocs":
        s = sub(s, "const cs = view.getComputedStyle(n);",
                "const cs = { display: 'block', textTransform: 'none', cursor: 'auto', pointerEvents: 'auto', opacity: '1', visibility: 'visible', content: 'normal', contentVisibility: 'visible' };")
    elif name == "nobox":
        s = sub(s, "const r = n.getBoundingClientRect();", "const r = { left: 0, top: 0, width: 0, height: 0 };")
    elif name == "noattr":
        s = sub(s, "const at = n.attributes;", "const at = [];")
    elif name == "noids":
        s = sub(s, "N.backendNodeId.push(idOf(n));", "N.backendNodeId.push(0);")
    elif name == "notext":
        s = sub(s, "if (ct === 1 || ct === 3 || ct === 10) sn.push(c)", "if (ct === 1 || ct === 10) sn.push(c)")
    else:
        raise SystemExit(f"variants: no diagnostic {name}")
    return s


CANDIDATES = {
    "A": BASE,
    "B": b(BASE),
    "C": c(b(BASE)),
    "D": d(b(BASE)),
    "E": d(c(b(BASE))),
}
DIAGNOSTICS = {k: diag(k) for k in ("nocs", "nobox", "noattr", "noids", "notext")}

if __name__ == "__main__":
    import sys
    out = sys.argv[1] if len(sys.argv) > 1 else "."
    for k, v in {**CANDIDATES, **{"d-" + k: v for k, v in DIAGNOSTICS.items()}}.items():
        with open(os.path.join(out, f"{k}.js"), "w") as f:
            f.write(v + "\n")
        print(k, len(v))
