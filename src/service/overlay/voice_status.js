(async () => {
  const { callJsonApi } = await import('/js/api.js');
  const status = await callJsonApi('/plugins/_whisper_stt/status', {});
  return {
    enabled: status?.enabled === true,
    model: {
      ready: status?.model?.ready === true,
      loading: status?.model?.loading === true,
      loaded_model: String(status?.model?.loaded_model || '').slice(0, 32)
    },
    config: { model_size: String(status?.config?.model_size || '').slice(0, 32) },
    package: {
      version: String(status?.package?.version || '').slice(0, 64)
    }
  };
})()
