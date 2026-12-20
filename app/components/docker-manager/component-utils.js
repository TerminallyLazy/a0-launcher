function byId(id) { return document.getElementById(id); }

function asText(value) {
  return typeof value === "string" ? value.trim() : "";
}

function compactText(value, fallback = "") {
  const text = String(value || "").trim();
  return text || fallback;
}

function clearChildren(element) {
  if (!element) return;
  while (element.firstChild) element.removeChild(element.firstChild);
  while (element.children && element.children.length) element.removeChild(element.children[0]);
}

function escapeHtml(value) {
  return String(value || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function makeButton(label, className, disabled = false) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = className;
  button.textContent = label;
  button.disabled = !!disabled;
  return button;
}

function focusableWithin(root) {
  return Array.from(root.querySelectorAll("button:not([disabled]), [href], input, select, textarea, [tabindex]:not([tabindex='-1'])"))
    .filter((el) => !el.hidden);
}

function setPageBlocked(blocked) {
  const page = document.querySelector(".dm-page");
  if (!page) return;
  if ("inert" in page) page.inert = !!blocked;
  if (blocked) page.setAttribute("aria-hidden", "true");
  else page.removeAttribute("aria-hidden");
}

function closeDialog(dialog) {
  if (dialog && dialog.parentNode) dialog.parentNode.removeChild(dialog);
}

// WKWebView silently cancels JavaScript confirmations without a native delegate.
// A modal HTML dialog keeps the decision, focus and Escape handling in this page.
async function confirmAction({ title, description, action, destructive = false }) {
  if (byId("dmConfirmDialog")) return false;
  const dialog = document.createElement("dialog");
  dialog.id = "dmConfirmDialog";
  dialog.className = "dm-dialog";
  dialog.setAttribute("role", "alertdialog");
  dialog.setAttribute("aria-modal", "true");
  dialog.setAttribute("aria-labelledby", "dmConfirmTitle");
  dialog.setAttribute("aria-describedby", "dmConfirmDescription");

  const header = document.createElement("div");
  header.className = "dm-dialog-header";
  const heading = document.createElement("h2");
  heading.id = "dmConfirmTitle";
  heading.className = "dm-dialog-title";
  heading.textContent = title;
  header.appendChild(heading);

  const body = document.createElement("div");
  body.className = "dm-dialog-body";
  const copy = document.createElement("p");
  copy.id = "dmConfirmDescription";
  copy.className = "dm-dialog-copy";
  copy.textContent = description;
  body.appendChild(copy);

  const footer = document.createElement("div");
  footer.className = "dm-dialog-footer";
  const cancel = makeButton("Cancel", "button");
  cancel.autofocus = true;
  const accept = makeButton(action, destructive ? "button cancel" : "button confirm");
  cancel.addEventListener("click", () => dialog.close("cancel"));
  accept.addEventListener("click", () => dialog.close("accept"));
  footer.append(cancel, accept);
  dialog.append(header, body, footer);

  document.body.appendChild(dialog);
  try {
    dialog.showModal();
    return await new Promise(resolve => {
      dialog.addEventListener("close", () => resolve(dialog.returnValue === "accept"), { once: true });
    });
  } catch {
    window.toastFrontendError?.("Could not open the confirmation. No changes were made.");
    return false;
  } finally {
    dialog.remove();
  }
}

export {
  byId,
  asText,
  compactText,
  clearChildren,
  escapeHtml,
  makeButton,
  focusableWithin,
  setPageBlocked,
  closeDialog,
  confirmAction
};
