(() => {
    if (!document.body) return '';
    const walker = document.createTreeWalker(document.body, 4);
    const viewport = [];
    const remaining = [];
    const obscured = new WeakMap();
    const rendered = new WeakMap();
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
    function measure(element) {
        if (rendered.has(element)) return rendered.get(element);
        const css = getComputedStyle(element);
        const boxes = element.getClientRects();
        let visible = null;
        if (boxes.length && css.visibility === 'visible' && !isObscured(element)) {
            visible = Array.from(boxes).some(r => r.width > 0 && r.height > 0 &&
                r.left < innerWidth && r.right > 0 && r.top < innerHeight && r.bottom > 0);
        }
        rendered.set(element, visible);
        return visible;
    }

    // At request time, prioritize what the user currently sees before
    // spending the rest of the context budget on offscreen document text.
    let visibleChars = 0;
    let remainingChars = 0;
    for (let seen = 0, node; seen < 6500 && visibleChars < 14000 && (node = walker.nextNode()); seen++) {
        const el = node.parentElement;
        if (!el || el.closest('script,style,noscript,template,form,input,textarea,select,button,[contenteditable],[hidden],[aria-hidden="true"]')) continue;
        const onScreen = measure(el);
        if (onScreen === null) continue;
        const budget = 14000 - (onScreen ? visibleChars : remainingChars);
        if (budget <= 0) continue;
        const text = node.data.slice(0, budget).trim();
        if (!text) continue;
        if (onScreen) {
            viewport.push(text);
            visibleChars += text.length + 1;
        } else {
            remaining.push(text);
            remainingChars += text.length + 1;
        }
    }
    return viewport.concat(remaining).join('\n').slice(0, 14000);
})()
