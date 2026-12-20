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
    const visible = tabId => until(() => window.__a0Smoke({ probe: tabId }),
      tabId + ' lost its size, session or connection to the host');
    const id = new URLSearchParams(location.search).get('tabId');
    await report('document loaded');
    await until(() => innerWidth >= 600 && innerHeight >= 400, 'window did not fill Rune slot');
    if (id) {
      check(!window.launcherAPI.presentDashboard && !document.body.classList.contains('dm-native-dashboard'),
        'detached window received the Launcher dashboard');
      await until(() => document.querySelector('#detachedInstanceName')?.textContent === 'Rune fixture',
        'detached header did not render');
      const rejected = await api.reloadInstanceTab('instance-tab-999').then(() => false, () => true);
      check(rejected, 'another tab was reachable from the detached document');
      check((await api.setDetachedInstanceContentVisible(id, false)).visible === false, 'could not hide Instance');
      check((await api.setDetachedInstanceContentVisible(id, true)).visible === true, 'could not show Instance');
      await visible(id);
      check(!errors.length, 'detached document error');
      await report('detached window rendered, permissions enforced');
      document.getElementById('detachedReattach').click();
      return;
    }
    check(await window.launcherAPI.getAppVersion(), 'missing version');
    check((await api.getState()).remoteInstances?.[0]?.id === 'fixture', 'missing test state');
    await until(() => window.dockerManagerActions && document.body.innerText.includes('Rune fixture'),
      'missing dashboard or Instance card');
    await until(() => document.body.classList.contains('dm-native-dashboard'), 'Rune dashboard did not attach');
    check(getComputedStyle(document.querySelector('.dm-header')).display === 'none' &&
      getComputedStyle(document.querySelector('.dm-sidebar-host')).display === 'none', 'duplicate dashboard controls');
    const command = detail => window.dispatchEvent(new CustomEvent('dm:dashboard-action', { detail }));
    const section = () => document.querySelector('.dm-tab-content.active')?.dataset.tab;
    for (const tab of ['versions', 'settings', 'sessions']) {
      command(tab);
      check(section() === tab, 'Rune navigation failed for ' + tab);
    }
    await until(() => !window.__dmLastState.loading, 'inventory did not settle');
    await until(() => document.body.classList.contains('dm-native-instance-tools') &&
      getComputedStyle(document.querySelector('.dm-instances-actions').parentElement).display === 'none',
      'Rune Instance toolbar did not take over the dashboard actions');
    // Acknowledging the snapshot precedes Rune layout and the WebView resize.
    // Check both sizes against the native content area, allowing DPI rounding.
    const { height, tools } = await window.__a0Smoke({ viewport: true });
    const fits = expected => Math.abs(innerHeight - expected) <= 2;
    await until(() => fits(height - tools), 'Instance toolbar did not reserve its height');
    command('versions');
    await until(() => fits(height), 'Versions did not reclaim the Instance toolbar height');
    command('connect');
    check(!document.getElementById('remoteInstanceDialog'), 'stale toolbar action escaped the Instances page');
    command('sessions');
    await until(() => fits(height - tools), 'Instance toolbar did not return');
    command('connect');
    await until(() => document.getElementById('remoteInstanceDialog'), 'native Add remote action failed');
    document.querySelector('#remoteInstanceDialog .dm-dialog-footer [data-dialog-close]').click();
    await until(() => !document.getElementById('remoteInstanceDialog'), 'remote dialog remained open');
    const dashboardWidth = innerWidth;
    const grid = document.querySelector('.dm-tab-content.active');
    check(grid.scrollWidth <= grid.clientWidth + 1, 'Instance cards exceed the dashboard width');
    const card = Array.from(document.querySelectorAll('.dm-card-title'))
      .find(el => el.textContent === 'Rune fixture')?.closest('.dm-card');
    const menu = card.querySelector('.dm-card-menu-trigger');
    menu.click();
    command('sessions');
    check(menu.getAttribute('aria-expanded') === 'false', 'native navigation left a card menu open');
    menu.click();
    const configure = Array.from(card.querySelectorAll('.dm-card-menu-item'))
      .find(el => el.lastElementChild.textContent === 'Configure');
    configure.click();
    const dialog = document.getElementById('remoteInstanceDialog');
    command('settings');
    check(section() === 'sessions', 'dashboard navigation escaped a modal');
    check(dialog?.innerText.includes('Automatic sign-in paused'), 'missing legacy sign-in notice');
    check(dialog.querySelector('#remoteAuthPassword').value === '', 'password field was populated');
    const input = dialog.querySelector('#remoteInstanceUrl');
    input.value = 'https://example.invalid';
    input.dispatchEvent(new Event('input'));
    const trust = dialog.querySelector('#remoteAllowUntrustedCertificate');
    check(!dialog.querySelector('#remoteCertificateOptions').hidden && !trust.disabled && !trust.checked,
      'health check certificate permission was not opt-in');
    check(!dialog.querySelector('#remoteHostAccessConfigured').checked, 'Host access was switched on');
    dialog.querySelector('.dm-dialog-footer [data-dialog-close]').click();
    await until(() => !document.getElementById('remoteInstanceDialog'), 'cancel did not close Configure');
    await report('dashboard, credential recovery and consent defaults verified');
    const target = { kind: 'remote', instanceId: 'fixture' };
    const opened = await api.openInstanceUi(target);
    check(opened?.opened, 'open failed ' + (opened?.message || ''));
    const tabId = opened.tabId;
    await until(() => innerWidth > dashboardWidth && fits(height) &&
      document.querySelector('#dmInstanceTabViewport')?.getBoundingClientRect().height > 100,
      'Instance did not reclaim the native sidebar or its tab viewport');
    await visible(tabId);
    check((await api.selectInstanceHome()).tabs[0]?.active === false, 'home selection failed');
    await until(() => innerWidth === dashboardWidth, 'native dashboard did not return on Home');
    command('connect');
    await until(() => document.getElementById('remoteInstanceDialog'), 'Add remote unavailable on Home');
    const tab = document.querySelector('.dm-instance-tab[data-tab-id]')?.getBoundingClientRect();
    check(tab?.width && document.elementFromPoint(tab.x + tab.width / 2, tab.y + tab.height / 2)
      ?.closest('#remoteInstanceDialog'), 'live tab overlays remote form');
    document.querySelector('#remoteInstanceDialog .dm-dialog-footer [data-dialog-close]').click();
    await until(() => !document.getElementById('remoteInstanceDialog'), 'remote form did not close on Home');
    check((await api.openInstanceUi(target)).focusedExisting, 'did not reuse tab');
    await report('opened Instance, returned home, reused live tab');
    check((await api.detachInstanceTab(tabId)).detached, 'detach failed');
    await until(async () => {
      const tab = (await api.getInstanceTabs()).tabs[0];
      return tab?.id === tabId && !tab.detached && tab.active;
    }, 'reattach failed');
    await visible(tabId);
    const second = await api.openInstanceUi({ kind: 'remote', instanceId: 'second' });
    check(second?.opened && second.tabId !== tabId, 'second Instance did not open');
    await until(async () => {
      const tab = (await api.getInstanceTabs()).tabs.find(item => item.id === second.tabId);
      return tab?.favicon?.startsWith('data:image/');
    }, 'lost the Instance observer after splash replacement');
    await report('observed the new favicon after splash replacement');
    await visible(second.tabId);
    await api.selectInstanceTab(tabId);
    await visible(tabId);
    check((await api.closeInstanceTab(second.tabId)).tabs?.length === 1, 'second tab close failed');
    check((await api.closeInstanceTab(tabId)).tabs?.length === 0, 'close failed');
    await until(() => innerWidth === dashboardWidth && fits(height - tools),
      'closing tabs did not restore the dashboard');
    const capture = await window.__a0Smoke({ preview: 'dashboard' });
    await until(() => document.querySelectorAll('#localList .dm-card-title').length === 6 &&
      !document.getElementById('createLocalInstanceBtn').disabled, 'mixed dashboard did not render');
    const search = document.getElementById('instanceSearch');
    const choose = kind => document.querySelector('#instanceFilters [data-kind="' + kind + '"]').click();
    const results = () => document.querySelectorAll('#localList .dm-instance-card:not([hidden])');
    const find = value => {
      search.value = value;
      search.dispatchEvent(new Event('input', { bubbles: true }));
    };
    choose('remote');
    check(results().length === 2, 'remote filter included local Instances');
    find('TEAM example.org');
    check(results().length === 1 && results()[0].querySelector('.dm-card-title').textContent === 'Team',
      'search did not match the remote name and address');
    // Force a card rebuild as a refresh starts and finishes.
    const before = results()[0];
    const state = window.__dmLastState;
    for (const detail of [{ ...state, loading: !state.loading }, state]) {
      window.dispatchEvent(new CustomEvent('dm:state', { detail }));
    }
    check(search.value === 'TEAM example.org' && results().length === 1 && results()[0] !== before,
      'refresh failed to rebuild the filtered inventory');
    choose('local');
    check(!results().length && !document.getElementById('instanceNoResults').hidden, 'missing filter recovery');
    document.querySelector('#instanceNoResults button').click();
    check(results().length === 6 && !search.value, 'could not restore the full inventory');
    search.blur();
    check(Array.from(results()).every(item => item.scrollWidth <= item.clientWidth + 1 &&
      item.querySelectorAll('.dm-card-title').length === 1 && item.querySelector('.dm-instance-emblem > *')),
      'an Instance card overflowed or lost its identity');
    await report('local and remote cards ready');
    if (capture) await pause(3500);
    await window.__a0Smoke({ preview: 'install' });
    await until(() => document.querySelector('#operationProgressDialog .dm-setup-showcase img')?.naturalWidth > 0,
      'installation walkthrough did not load');
    command('settings');
    check(section() === 'sessions', 'navigation bypassed the installation dialog');
    await report('installation walkthrough ready');
    if (capture) await pause(3500);
    check(!errors.length, 'renderer error');
    await report('reattached, checked same-origin isolation and closed both Instances', true);
  }
  window.addEventListener('DOMContentLoaded', () => {
    run().catch(error => report([error.message, ...errors.slice(0, 4)].join(' | '), false));
  }, { once: true });
})();
