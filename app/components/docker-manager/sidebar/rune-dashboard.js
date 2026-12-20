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

export function runDashboardAction(action, snapshot, actions, navigate) {
  if (!snapshot || snapshot.active || snapshot.blocked || snapshot.update === "installing") return;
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
    return dashboardSnapshot(state, section, blocked);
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
  window.addEventListener("dm:dashboard-action", event => {
    runDashboardAction(event.detail, current(), window.dockerManagerActions, tab => {
      window.dispatchEvent(new CustomEvent("dm:navigate", {
        detail: { tab, userInitiated: true, source: "sidebar" }
      }));
    });
  });
  window.addEventListener("dm:state", publish);
  window.addEventListener("dm:nav", publish);
  // Dialogs are siblings of the dashboard. Avoid observing the whole inventory
  // subtree or forwarding text, file names, identities or endpoints.
  const dialogs = new MutationObserver(publish);
  dialogs.observe(document.body, { childList: true });
  dialogs.observe(page, { attributes: true, attributeFilter: ["inert", "aria-hidden"] });
  publish();
}

if (typeof window !== "undefined" && typeof window.launcherAPI?.presentDashboard === "function") {
  bindDashboard(window.launcherAPI.presentDashboard);
}
