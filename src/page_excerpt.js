(() => {
    if (!document.body) return '';
    const walker = document.createTreeWalker(document.body, 4);
    const out = [];
    const obscured = new WeakMap();
    function isObscured(element) {
        const chain = [];
        let parent = element;
        for (; parent && !obscured.has(parent); parent = parent.parentElement) {
            chain.push(parent);
        }
        let hidden = parent ? obscured.get(parent) : false;
        for (let i = chain.length - 1; i >= 0; i--) {
            const current = chain[i];
            const style = getComputedStyle(current);
            hidden = hidden || style.opacity === '0' || style.contentVisibility === 'hidden';
            obscured.set(current, hidden);
        }
        return hidden;
    }
    let chars = 0;
    for (let seen = 0, node; seen < 6500 && chars < 14000 && (node = walker.nextNode()); seen++) {
        const el = node.parentElement;
        if (!el || el.closest('script,style,noscript,template,form,input,textarea,select,button,[contenteditable],[hidden],[aria-hidden="true"]')) continue;
        if (!el.getClientRects().length) continue;
        const css = getComputedStyle(el);
        if (css.visibility !== 'visible' || isObscured(el)) continue;
        const text = node.data.slice(0, 14000 - chars).trim();
        if (!text) continue;
        out.push(text);
        chars += text.length + 1;
    }
    return out.join('\n');
})()
