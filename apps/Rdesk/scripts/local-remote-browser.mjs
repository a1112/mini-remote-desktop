const SESSION_MODULE = '/src/app/services/browserRemoteSessionService.ts';

export async function installSession({ modulePath, options }) {
  const service = await import(modulePath);
  let id;
  try {
    const result = await service.createBrowserRemoteSession(options.deviceId, {
      temporaryPassword: options.temporaryPassword,
      routePreference: options.routePreference,
      targetDeviceName: 'Rdesk local automation',
    });
    id = result.sessionId;
  } catch (error) {
    const message = error instanceof Error ? error.message : 'Unable to create the remote session';
    return { error: message.replaceAll(options.temporaryPassword, '[redacted]').slice(0, 256) };
  } finally {
    options.temporaryPassword = '';
  }

  const video = document.createElement('video');
  video.muted = true;
  video.playsInline = true;
  video.setAttribute('aria-hidden', 'true');
  video.style.cssText = 'position:absolute;width:1px;height:1px;pointer-events:none';
  document.body.append(video);

  let state = { phase: 'waiting_consent', grantedScopes: [] };
  let frameCount = 0;
  let frameWidth = null;
  let frameHeight = null;
  let frameCallback;
  let handle;
  let inputSinceRelease = false;

  function onFrame() {
    const width = video.videoWidth;
    const height = video.videoHeight;
    if (width > 0 && height > 0) {
      frameCount += 1;
      if (width !== frameWidth || height !== frameHeight) {
        frameWidth = width;
        frameHeight = height;
        handle.markVideoReady(width, height);
      }
    }
    frameCallback = video.requestVideoFrameCallback(onFrame);
  }

  try {
    handle = service.attachBrowserRemoteSession(id, {
      onState: next => { state = next; },
      onVideoStream: stream => {
        video.srcObject = stream;
        void video.play().catch(() => undefined);
        if (frameCallback === undefined) frameCallback = video.requestVideoFrameCallback(onFrame);
      },
    });
  } catch {
    await service.closeBrowserRemoteSession(id, 'local_api_attach_failed').catch(() => undefined);
    return { error: 'Unable to attach to the remote session' };
  }

  const onBlur = () => { void handle.releaseInputs('window_blur').catch(() => undefined); };
  const onHidden = () => {
    if (document.visibilityState === 'hidden') void handle.releaseInputs('document_hidden').catch(() => undefined);
  };
  const onPageHide = () => { void handle.close('page_hidden').catch(() => undefined); };
  window.addEventListener('blur', onBlur);
  document.addEventListener('visibilitychange', onHidden);
  window.addEventListener('pagehide', onPageHide);

  window.rdeskLocalSession = {
    state: () => ({
      phase: state.phase,
      grantedScopes: state.grantedScopes,
      route: state.route ?? null,
      frameWidth,
      frameHeight,
      frameCount,
      error: state.error ?? null,
    }),
    frame: () => {
      if (state.phase !== 'streaming' || !state.grantedScopes.includes('screen.view') ||
          !frameCount || video.readyState < 2) throw new Error('No authorized decoded video frame is ready');
      const canvas = document.createElement('canvas');
      canvas.width = frameWidth;
      canvas.height = frameHeight;
      canvas.getContext('2d', { alpha: false }).drawImage(video, 0, 0);
      return canvas.toDataURL('image/png').split(',')[1];
    },
    input: async input => {
      const { kind, x, y, button, delta, axis, code, pressed } = input;
      if (kind !== 'key' && (x >= frameWidth || y >= frameHeight)) throw new Error('Frame dimensions changed');
      inputSinceRelease = true;
      if (kind === 'move') return handle.sendInput({ kind: 'mouse_move', x, y });
      if (kind === 'button') return handle.sendPointerAction({ x, y }, { kind: 'mouse_button', button, pressed });
      if (kind === 'click') {
        await handle.sendPointerAction({ x, y }, { kind: 'mouse_button', button, pressed: true });
        return handle.sendPointerAction({ x, y }, { kind: 'mouse_button', button, pressed: false });
      }
      if (kind === 'scroll') {
        const wheel = axis === 'horizontal' ? 'mouse_horizontal_wheel' : 'mouse_wheel';
        return handle.sendPointerAction({ x, y }, { kind: wheel, delta });
      }
      const key = { kind: 'virtual_key', code };
      if (pressed !== undefined) return handle.sendInput({ kind: 'key', key, pressed });
      await handle.sendInput({ kind: 'key', key, pressed: true });
      return handle.sendInput({ kind: 'key', key, pressed: false });
    },
    release: async () => {
      await handle.releaseInputs('local_api_release');
      // The production peer treats release on a closed channel as a no-op. Once input
      // has been sent, only a release completed on the active channel is confirmable.
      if (inputSinceRelease && state.phase !== 'streaming') throw new Error('Remote input release could not be confirmed');
      inputSinceRelease = false;
    },
    close: async () => {
      window.removeEventListener('blur', onBlur);
      document.removeEventListener('visibilitychange', onHidden);
      window.removeEventListener('pagehide', onPageHide);
      if (frameCallback !== undefined) video.cancelVideoFrameCallback(frameCallback);
      // Release while the verified control channel is still active. Always revoke the session.
      await handle.releaseInputs('local_api_close').catch(() => undefined);
      await handle.close('local_api_close');
    },
  };
  return { id };
}

export async function createBrowserController({ url, playwrightModule }) {
  const configured = await import(playwrightModule || 'playwright');
  const { chromium } = configured.default ?? configured;
  const executablePath = process.env.MRD_BROWSER_EXECUTABLE_PATH;
  const browser = await chromium.launch({
    headless: true,
    args: ['--autoplay-policy=no-user-gesture-required'],
    handleSIGHUP: false,
    handleSIGINT: false,
    handleSIGTERM: false,
    ...(executablePath ? { executablePath } : { channel: 'chrome' }),
  });
  const sessions = new Set();

  async function openSession(options) {
    const page = await browser.newPage();
    let result;
    try {
      await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 15_000 });
      result = await page.evaluate(installSession, { modulePath: SESSION_MODULE, options });
    } catch {
      await page.close().catch(() => undefined);
      throw new Error('Unable to start the local Rdesk guest session');
    }
    if (result.error) {
      await page.close().catch(() => undefined);
      throw new Error(result.error);
    }

    const call = (operation, input) => page.evaluate(
      ({ operation, input }) => window.rdeskLocalSession[operation](input),
      { operation, input },
    );
    const session = {
      id: result.id,
      state: () => call('state'),
      frame: async () => Buffer.from(await call('frame'), 'base64'),
      input: input => call('input', input),
      release: () => call('release'),
      close: async () => {
        try {
          await call('close');
        } finally {
          sessions.delete(session);
          await page.close();
        }
      },
    };
    sessions.add(session);
    return session;
  }

  return {
    openSession,
    close: async () => {
      await Promise.allSettled([...sessions].map(session => session.close()));
      await browser.close();
    },
  };
}
