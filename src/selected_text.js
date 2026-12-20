(x, y) => {
  // No form values, editable regions or cross-origin frames.
  const hit = document.elementFromPoint(x, y);
  if (!hit || hit.isContentEditable || hit.closest("input, textarea, select, iframe, frame")) return "";
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed) return "";
  // The native context menu already checked the exact DOM offset. Reject
  // stale selections if the page changed before this script ran.
  if (!selection.rangeCount || !selection.getRangeAt(0).intersectsNode(hit)) return "";
  return String(selection).slice(0, 12000);
}
