// Only the trusted Launcher page hosts a rail. Keep the renderer's canonical
// state and intent handlers for both the Rune and the HTML presentations.
const sections = new Set(["sessions", "versions", "advanced", "settings"]);
const resources = new Set(["docs", "apiDashboard", "support"]);
const updateStates = new Set([
  "up-to-date", "error", "checking", "update-available", "downloading", "downloaded", "installing"
]);
const installLabels = new Set(["Install and restart", "Open disk image", "Open installer", "Show AppImage"]);

export function dashboardSnapshot(state, section, blocked) {
  const local = Array.isArray(state.containers) ? state.containers : [];
  const remote = Array.isArray(state.remoteInstances) ? state.remoteInstances : [];
  const { tabs, activeTabId } = state.instanceTabs || {};
  const active = Array.isArray(tabs) && tabs.some(tab =>
    !tab?.detached && (tab?.active || (activeTabId && tab?.id === activeTabId)));
  const update = state.meta?.launcherUpdate;
  return {
    section: sections.has(section) ? section : "sessions",
    active, blocked, loading: !!state.loading, loaded: !!state.stateLoaded,
    failed: !!state.error, available: !!state.dockerAvailable || state.runtime?.state === "ready",
    local: local.length,
    running: local.filter(item => item?.state?.toLowerCase?.() === "running").length,
    remote: remote.length,
    online: remote.filter(item => item?.health?.status?.toLowerCase?.() === "online").length,
    checking: remote.some(item => !["online", "offline"].includes(item?.health?.status?.toLowerCase?.())),
    update: updateStates.has(update?.state) ? update.state : "disabled",
    percent: Math.floor(100 * Math.min(1, Math.max(0, Number(update?.progress) || 0))),
    install: installLabels.has(update?.button) ? update.button : "Install update"
  };
}

const toolIds = Object.freeze({
  runtime: "runtimeSetupBtn",
  create: "createLocalInstanceBtn",
  connect: "addRemoteInstanceBtn"
});

function instanceTools() {
  if (!window.launcherAPI?.nativeInstanceTools) return null;
  const tools = {};
  for (const [action, id] of Object.entries(toolIds)) {
    const button = document.getElementById(id);
    if (!button?.dataset.bound) return null;
    if (action === "create" && button.disabled) {
      if (button.title === "Agent Zero versions are not ready yet") tools.createReason = "versions";
      if (button.title === "Another operation is running") tools.createReason = "busy";
    }
    tools[action] = action === "runtime" && button.hidden ? null : !button.disabled && !button.hidden;
  }
  return tools;
}

function openInstanceDialog(action) {
  const button = document.getElementById(toolIds[action]);
  // Recheck the canonical form trigger even after accepting the action.
  if (button?.dataset.bound && !button.disabled && !button.hidden) button.click();
}

export function runDashboardAction(action, snapshot, actions, navigate, openDialog = openInstanceDialog) {
  if (!snapshot || snapshot.active || snapshot.blocked || snapshot.update === "installing") return;
  if (typeof action !== "string") return;
  if (Object.hasOwn(toolIds, action) && snapshot.section === "sessions" &&
      snapshot.tools?.[action] === true) return openDialog(action);
  if (sections.has(action)) return navigate(action);
  if (resources.has(action)) return actions.openResourceLink(action);
  if (action === "refresh" && !snapshot.loading) return actions.refresh();
  // A delayed click must never advance to a different stage, especially from
  // requesting a download to requesting an installer handoff.
  if (action === "check" && ["up-to-date", "error"].includes(snapshot.update)) return actions.checkLauncherUpdate();
  if (action === "download" && snapshot.update === "update-available") return actions.downloadLauncherUpdate();
  if (action === "install" && snapshot.update === "downloaded") return actions.installLauncherUpdate();
}

function bindDashboard(present) {
  let last;
  const page = document.querySelector(".dm-page");
  if (!page) return;
  function current() {
    const state = window.__dmLastState;
    // Wait for the existing sidebar router before accepting navigation.
    const section = document.querySelector(".dm-nav-item.active[data-bound]")?.dataset.tab;
    if (!section || !state || !window.dockerManagerActions) return null;
    const blocked = !!(page.inert || page.getAttribute("aria-hidden") === "true" ||
      document.querySelector(".dm-dialog-backdrop, dialog[open], [aria-modal='true']"));
    const snapshot = dashboardSnapshot(state, section, blocked);
    const tools = instanceTools();
    if (tools) snapshot.tools = tools;
    return snapshot;
  }
  function publish() {
    const value = current();
    if (!value) return;
    const key = JSON.stringify(value);
    if (last === key) return;
    present(value);
    last = key;
  }
  window.addEventListener("dm:dashboard-ready", () => {
    document.body.classList.add("dm-native-dashboard");
  }, { once: true });
  window.addEventListener("dm:instance-tools-ready", () => {
    document.body.classList.add("dm-native-instance-tools");
  }, { once: true });
  window.addEventListener("dm:dashboard-action", event => {
    runDashboardAction(event.detail, current(), window.dockerManagerActions, tab => {
      window.dispatchEvent(new CustomEvent("dm:navigate", {
        detail: { tab, userInitiated: true, source: "sidebar" }
      }));
    });
  });
  // Local controls may mount after navigation or update later in the same
  // state event. Observe only the three buttons, never the Instance cards.
  const controls = new MutationObserver(publish);
  function bindTools() {
    const group = document.querySelector(".dm-instances-actions");
    if (group) controls.observe(group, {
      attributes: true, subtree: true, attributeFilter: ["disabled", "hidden", "title", "data-bound"]
    });
    publish();
  }
  window.addEventListener("dm:state", () => queueMicrotask(bindTools));
  window.addEventListener("dm:instance-tools-bound", bindTools);
  window.addEventListener("dm:nav", publish);
  // Dialogs are siblings of the dashboard. Avoid observing the whole inventory
  // subtree or forwarding text, file names, identities or endpoints.
  const dialogs = new MutationObserver(publish);
  dialogs.observe(document.body, { childList: true });
  dialogs.observe(page, { attributes: true, attributeFilter: ["inert", "aria-hidden"] });
  bindTools();
}

if (typeof window !== "undefined" && typeof window.launcherAPI?.presentDashboard === "function") {
  bindDashboard(window.launcherAPI.presentDashboard);
}
