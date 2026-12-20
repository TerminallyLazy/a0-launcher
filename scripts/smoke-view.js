// Injected by the native host only for --smoke-test and only on Launcher pages.
(() => {
  if (window !== window.top) return;
  const errors = [];
  window.addEventListener('error', e => errors.push(e.message || e.target?.src || e.target?.href || 'load'), true);
  window.addEventListener('unhandledrejection', e => errors.push(e.reason?.message || 'rejection'));
  const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
  const report = (step, ok) => window.__a0Smoke({ step, ok });
  const check = (ok, message) => { if (!ok) throw new Error(message); };
  async function until(match, message) {
    for (let i = 0; i < 100; ++i) {
      if (await match()) return;
      await pause(80);
    }
    throw new Error(message + ' (' + innerWidth + '×' + innerHeight + ')');
  }

  async function run() {
    const api = window.dockerManagerAPI;
    const id = new URLSearchParams(location.search).get('tabId');
    await report('document loaded');
    await until(() => innerWidth >= 600 && innerHeight >= 400, 'window did not fill Rune slot');
    if (id) {
      await until(() => document.querySelector('#detachedInstanceName')?.textContent === 'Rune fixture',
        'detached header did not render');
      const rejected = await api.reloadInstanceTab('instance-tab-999').then(() => false, () => true);
      check(rejected, 'another tab was reachable from the detached document');
      check((await api.setDetachedInstanceContentVisible(id, false)).visible === false, 'could not hide Instance');
      check((await api.setDetachedInstanceContentVisible(id, true)).visible === true, 'could not show Instance');
      check(!errors.length, 'detached document error');
      await report('detached window rendered, permissions enforced');
      document.getElementById('detachedReattach').click();
      return;
    }
    check(await window.launcherAPI.getAppVersion(), 'missing version');
    check((await api.getState()).remoteInstances?.[0]?.id === 'fixture', 'missing test state');
    await until(() => window.dockerManagerActions && document.body.innerText.includes('Rune fixture'),
      'missing dashboard or Instance card');
    await report('real dashboard rendered');
    const target = { kind: 'remote', instanceId: 'fixture' };
    const opened = await api.openInstanceUi(target);
    check(opened?.opened, 'open failed ' + (opened?.message || ''));
    const tabId = opened.tabId;
    await until(() => document.querySelector('#dmInstanceTabViewport')?.getBoundingClientRect().height > 100,
      'missing tab viewport');
    await pause(300);
    check((await api.selectInstanceHome()).tabs[0]?.active === false, 'home selection failed');
    check((await api.openInstanceUi(target)).focusedExisting, 'did not reuse tab');
    await report('opened Instance, returned home, reused live tab');
    check((await api.detachInstanceTab(tabId)).detached, 'detach failed');
    await until(async () => {
      const tab = (await api.getInstanceTabs()).tabs[0];
      return tab?.id === tabId && !tab.detached && tab.active;
    }, 'reattach failed');
    await pause(300);
    check((await api.closeInstanceTab(tabId)).tabs?.length === 0, 'close failed');
    check(!errors.length, 'renderer error');
    await report('reattached and closed Instance', true);
  }
  window.addEventListener('DOMContentLoaded', () => {
    run().catch(error => report([error.message, ...errors.slice(0, 4)].join(' | '), false));
  }, { once: true });
})();
