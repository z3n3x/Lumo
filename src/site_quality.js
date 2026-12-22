/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

// Diagnostic counts only. Avoid collecting page text, URLs, or user input.
(phase) => {
    const visible = (el) => {
        const r = el.getBoundingClientRect();
        const style = getComputedStyle(el);
        return r.width > 0 && r.height > 0 && r.right > 0 && r.bottom > 0 &&
            r.left < innerWidth && r.top < innerHeight &&
            style.visibility === "visible" && style.display !== "none";
    };
    const tally = (images) => {
        const result = { loaded: 0, pending: 0, failed: 0 };
        for (const image of images) {
            if (image.naturalWidth > 0) result.loaded++;
            else if (!image.complete || (!image.currentSrc && image.loading === "lazy")) result.pending++;
            else if (image.currentSrc || image.getAttribute("src")) result.failed++;
        }
        return result;
    };
    const images = Array.from(document.images);
    const matching = (selector) => Array.from(document.querySelectorAll(selector)).filter(visible);
    const svg = matching("svg");
    const icons = new Set(matching('button, a, [role="button"], [class*="icon" i]'));
    const cssImageControls = [...icons].filter((el) =>
        [null, "::before", "::after"].some((pseudo) =>
            (pseudo ? getComputedStyle(el, pseudo) : getComputedStyle(el)).backgroundImage.includes("url("))).length;
    const search = matching("input").find((el) => !el.disabled && !el.readOnly &&
        (el.type === "text" || el.type === "search") &&
        (el.type === "search" || /^(q|text)$/.test(el.name) || el.closest('[role="search"]') ||
            /поиск|search/i.test(el.placeholder)));
    let searchInputWorks = false;
    if (search && phase === 8) {
        const previous = document.activeElement;
        const value = search.value;
        try {
            search.focus({ preventScroll: true });
            search.setRangeText("Lumo", 0, search.value.length, "end");
            searchInputWorks = document.activeElement === search && search.value === "Lumo";
        } catch (_) {
            searchInputWorks = false;
        } finally {
            search.value = value;
            if (previous && previous !== search) previous.focus({ preventScroll: true });
        }
    }
    const maxY = Math.max(0, document.documentElement.scrollHeight - innerHeight);
    const metrics = {
        phase,
        ready: document.readyState,
        viewport: [innerWidth, innerHeight, devicePixelRatio],
        images: tally(images),
        visibleImages: tally(images.filter(visible)),
        visibleSvg: svg.length,
        svgWithGeometry: svg.filter((el) => {
            try {
                const b = el.getBBox();
                return b.width > 0 && b.height > 0;
            } catch (_) {
                return false;
            }
        }).length,
        cssImageControls,
        links: matching("a[href]").length,
        buttons: matching('button, [role="button"]').length,
        signIn: matching('a, button, [role="button"]').some((el) =>
            /^(войти|вход|sign\s+in|log\s+in)$/i.test((el.textContent || "").trim())),
        searchInputWorks,
        y: Math.round(scrollY),
        maxY: Math.round(maxY),
        failedResourceResponses: performance.getEntriesByType("resource")
            .filter((entry) => entry.responseStatus >= 400).length,
    };
    if (phase === 8 || phase === 15) {
        window.scrollTo(0, Math.min(phase === 8 ? 600 : 1200, maxY));
    }
    return JSON.stringify(metrics);
}
