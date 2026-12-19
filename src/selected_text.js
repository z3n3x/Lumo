(x, y) => {
  // No form values, editable regions or cross-origin frames.
  const hit = document.elementFromPoint(x, y);
  if (!hit || hit.isContentEditable || hit.closest("input, textarea, select, iframe, frame")) return "";
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed) return "";
  for (let i = 0; i < Math.min(selection.rangeCount, 8); i++) {
    const range = selection.getRangeAt(i);
    const rects = range.getClientRects();
    for (let j = 0; j < rects.length; j++) {
      const rect = rects.item(j);
      if (!rect) continue;
      if (x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom)
        return String(selection).slice(0, 12000);
    }
  }
  return "";
}
