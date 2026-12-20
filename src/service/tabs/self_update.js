(() => new Promise((resolve) => {
    const address = window.location.href;
    const deadline = Date.now() + 20000;
    const openSelfUpdate = () => {
      if (window.location.href !== address) return resolve(false);
      const openModal = window.ensureModalOpen || window.openModal;
      if (typeof openModal === 'function' && document.readyState !== 'loading') {
        openModal('settings/external/self-update-modal.html');
        resolve(true);
        return;
      }
      if (Date.now() < deadline) {
        window.setTimeout(openSelfUpdate, 200);
        return;
      }
      if (window.history && window.location) {
        window.history.replaceState(null, '', '#section-self-update');
      }
      resolve(false);
    };
    openSelfUpdate();
  }))()
