(async () => {
  const session = globalThis.__a0TagMicrophoneSessionV1;
  if (session?.id !== "__SESSION__" || !session.cancel) return false;
  session.cancel();
  return true;
})()
