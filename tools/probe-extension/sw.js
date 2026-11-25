// Service worker of the probe extension. `probe()` is called from outside
// (DevTools Protocol, Runtime.evaluate in this worker) and returns one line
// per API: what it answered, or why it failed. Nothing here opens a window,
// shows a notification or asks for credentials.

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  sendResponse({ from: 'worker', tabId: sender.tab?.id ?? null, frameId: sender.frameId ?? null });
});

const within = (promise, ms = 4000) =>
  Promise.race([
    promise,
    new Promise((_, reject) => setTimeout(() => reject(new Error('no answer (timeout)')), ms)),
  ]);

const webTab = async () => (await chrome.tabs.query({ url: ['http://*/*', 'https://*/*'] }))[0];
// Every page the probe opens or fetches comes from the site that is already
// open, so the probe needs no internet access.
const site = async () => new URL((await webTab()).url).origin;

const TESTS = {
  'runtime.getManifest': async () => chrome.runtime.getManifest().name,
  'runtime.getPlatformInfo': async () => (await chrome.runtime.getPlatformInfo()).os,
  'runtime.getURL': async () => chrome.runtime.getURL('popup.html'),
  'i18n.getUILanguage': async () => chrome.i18n.getUILanguage(),
  'permissions.getAll': async () => (await chrome.permissions.getAll()).permissions.length + ' granted',
  'management.getSelf': async () => (await chrome.management.getSelf()).installType,

  'storage.local': async () => {
    await chrome.storage.local.set({ probe: 41 });
    return (await chrome.storage.local.get('probe')).probe + 1;
  },
  'storage.session': async () => {
    await chrome.storage.session.set({ probe: 41 });
    return (await chrome.storage.session.get('probe')).probe + 1;
  },
  'storage.sync': async () => {
    await chrome.storage.sync.set({ probe: 41 });
    return (await chrome.storage.sync.get('probe')).probe + 1;
  },

  'tabs.query': async () =>
    (await chrome.tabs.query({})).map((t) => `#${t.id} w${t.windowId} ${t.active ? 'active ' : ''}${t.url}`),
  'tabs.get': async () => (await chrome.tabs.get((await webTab()).id)).title,
  'tabs.sendMessage': async () => (await chrome.tabs.sendMessage((await webTab()).id, { ping: 1 })).title,
  'tabs.update': async () => (await chrome.tabs.update((await webTab()).id, { muted: true })).mutedInfo?.muted,
  'tabs.query active tab of the focused window': async () =>
    (await chrome.tabs.query({ active: true, lastFocusedWindow: true })).map((t) => t.url),
  'tabs.onUpdated fires on reload': async () => {
    const seen = [];
    const listener = (_id, change) => seen.push(change.status ?? Object.keys(change)[0]);
    chrome.tabs.onUpdated.addListener(listener);
    await chrome.tabs.reload((await webTab()).id);
    await new Promise((resolve) => setTimeout(resolve, 1500));
    chrome.tabs.onUpdated.removeListener(listener);
    return seen.join(',') || 'no events';
  },
  'tabs.update navigates': async () => {
    const tab = await webTab();
    await chrome.tabs.update(tab.id, { url: (await site()) + '/?navigated-by-extension' });
    await new Promise((resolve) => setTimeout(resolve, 1500));
    return new URL((await chrome.tabs.get(tab.id)).url).search;
  },
  'tabs.getZoom': async () => await chrome.tabs.getZoom((await webTab()).id),
  'tabs.captureVisibleTab': async () => (await chrome.tabs.captureVisibleTab()).slice(0, 22),
  'tabGroups.query': async () => (await chrome.tabGroups.query({})).length + ' groups',
  'windows.getAll': async () =>
    (await chrome.windows.getAll({ populate: true })).map((w) => `w${w.id} ${w.type} tabs=${w.tabs?.length}`),
  'windows.getCurrent': async () => (await chrome.windows.getCurrent()).id,

  'scripting.executeScript': async () => {
    const [frame] = await chrome.scripting.executeScript({
      target: { tabId: (await webTab()).id },
      func: () => document.title,
    });
    return frame.result;
  },
  'scripting.executeScript MAIN world': async () => {
    const [frame] = await chrome.scripting.executeScript({
      target: { tabId: (await webTab()).id },
      world: 'MAIN',
      func: () => typeof window.chrome,
    });
    return frame.result;
  },
  'scripting.insertCSS': async () => {
    await chrome.scripting.insertCSS({ target: { tabId: (await webTab()).id }, css: 'html{outline:0}' });
    return 'ok';
  },
  'scripting.registerContentScripts': async () => {
    await chrome.scripting.registerContentScripts([{ id: 'probe-dyn', js: ['content.js'], matches: ['https://example.net/*'] }]);
    const count = (await chrome.scripting.getRegisteredContentScripts()).length;
    await chrome.scripting.unregisterContentScripts({ ids: ['probe-dyn'] });
    return count + ' registered';
  },
  'userScripts.getScripts': async () => (await chrome.userScripts.getScripts()).length + ' scripts',

  'action.setBadgeText': async () => {
    await chrome.action.setBadgeText({ text: '7' });
    return await chrome.action.getBadgeText({});
  },
  'action.getPopup': async () => await chrome.action.getPopup({}),
  'action.openPopup': async () => typeof chrome.action.openPopup,
  'commands.getAll': async () => (await chrome.commands.getAll()).map((c) => `${c.name}=${c.shortcut}`),
  'contextMenus.create': async () =>
    await new Promise((resolve, reject) =>
      chrome.contextMenus.create({ id: 'probe', title: 'Probe', contexts: ['page'] }, () =>
        chrome.runtime.lastError ? reject(new Error(chrome.runtime.lastError.message)) : resolve('ok')
      )
    ),
  'sidePanel.getOptions': async () => JSON.stringify(await chrome.sidePanel.getOptions({})),
  'offscreen.createDocument': async () => {
    await chrome.offscreen.createDocument({ url: 'popup.html', reasons: ['DOM_PARSER'], justification: 'probe' });
    const has = await chrome.offscreen.hasDocument();
    await chrome.offscreen.closeDocument();
    return 'hasDocument=' + has;
  },
  'notifications (present only)': async () => typeof chrome.notifications.create,

  'alarms.create': async () => {
    await chrome.alarms.create('probe', { delayInMinutes: 60 });
    return (await chrome.alarms.getAll()).length + ' alarms';
  },
  'idle.queryState': async () => await chrome.idle.queryState(60),
  'power.requestKeepAwake': async () => {
    chrome.power.requestKeepAwake('system');
    chrome.power.releaseKeepAwake();
    return 'ok';
  },
  'system.memory.getInfo': async () => Math.round((await chrome.system.memory.getInfo()).capacity / 2 ** 30) + ' GB',
  'system.cpu.getInfo': async () => (await chrome.system.cpu.getInfo()).numOfProcessors + ' cpus',
  'system.display.getInfo': async () => (await chrome.system.display.getInfo()).length + ' displays',
  'system.storage.getInfo': async () => (await chrome.system.storage.getInfo()).length + ' units',
  'fontSettings.getFontList': async () => (await chrome.fontSettings.getFontList()).length + ' fonts',
  'tts.getVoices': async () => (await chrome.tts.getVoices()).length + ' voices',

  'cookies.getAll': async () => (await chrome.cookies.getAll({})).length + ' cookies',
  'cookies.set': async () => {
    const url = (await site()) + '/';
    await chrome.cookies.set({ url, name: 'probe', value: '1' });
    return (await chrome.cookies.get({ url, name: 'probe' }))?.value;
  },
  'webNavigation.getAllFrames': async () =>
    (await chrome.webNavigation.getAllFrames({ tabId: (await webTab()).id })).length + ' frames',
  'webRequest.onBeforeRequest': async () => {
    const seen = [];
    const listener = (details) => seen.push(details.url);
    chrome.webRequest.onBeforeRequest.addListener(listener, { urls: ['<all_urls>'] });
    await fetch((await site()) + '/?probe-webrequest').catch(() => {});
    await new Promise((resolve) => setTimeout(resolve, 300));
    chrome.webRequest.onBeforeRequest.removeListener(listener);
    return seen.length + ' requests seen';
  },
  'declarativeNetRequest.updateDynamicRules': async () => {
    await chrome.declarativeNetRequest.updateDynamicRules({
      removeRuleIds: [1],
      addRules: [{ id: 1, priority: 1, action: { type: 'block' }, condition: { urlFilter: '||blocked.example^' } }],
    });
    const count = (await chrome.declarativeNetRequest.getDynamicRules()).length;
    await chrome.declarativeNetRequest.updateDynamicRules({ removeRuleIds: [1] });
    return count + ' rule';
  },
  'proxy.settings.get': async () => (await chrome.proxy.settings.get({})).levelOfControl,
  'privacy.network': async () => Object.keys(chrome.privacy.network).length + ' settings',
  'contentSettings.javascript.get': async () =>
    (await chrome.contentSettings.javascript.get({ primaryUrl: 'https://example.org/' })).setting,
  'browsingData.settings': async () => Object.keys((await chrome.browsingData.settings()).dataToRemove).length + ' kinds',

  'history.search': async () => (await chrome.history.search({ text: '', maxResults: 5 })).length + ' items',
  'bookmarks.getTree': async () => (await chrome.bookmarks.getTree())[0].children?.length + ' roots',
  'bookmarks.create': async () => {
    const node = await chrome.bookmarks.create({ title: 'probe', url: 'https://example.org/' });
    await chrome.bookmarks.remove(node.id);
    return 'created and removed';
  },
  'downloads.search': async () => (await chrome.downloads.search({ limit: 5 })).length + ' items',
  'topSites.get': async () => (await chrome.topSites.get()).length + ' sites',
  'sessions.getRecentlyClosed': async () => (await chrome.sessions.getRecentlyClosed()).length + ' entries',
  'readingList.query': async () => (await chrome.readingList.query({})).length + ' entries',
  'pageCapture.saveAsMHTML': async () =>
    ((await chrome.pageCapture.saveAsMHTML({ tabId: (await webTab()).id }))?.size ?? 0) + ' bytes',

  'debugger.getTargets': async () => (await chrome.debugger.getTargets()).length + ' targets',
  'debugger.attach': async () => {
    const target = { tabId: (await webTab()).id };
    await chrome.debugger.attach(target, '1.3');
    const result = await chrome.debugger.sendCommand(target, 'Runtime.evaluate', { expression: '6*7' });
    await chrome.debugger.detach(target);
    return result.result.value;
  },
  'identity.getRedirectURL': async () => chrome.identity.getRedirectURL(),
  'identity.getAuthToken (no prompt)': async () =>
    typeof chrome.identity.getAuthToken === 'function'
      ? await chrome.identity.getAuthToken({ interactive: false }).then((t) => (t ? 'token returned' : 'empty'))
      : 'not a function',
  'identity.getProfileUserInfo': async () =>
    (await chrome.identity.getProfileUserInfo()).email ? 'signed-in profile' : 'no signed-in profile',

  // An extension must never be able to reach the browser's own interface
  // (in Feather: the toolbar page, which exposes `window.feather`).
  'SECURITY browser interface is out of reach': async () => {
    const reached = [];
    const isBrowserUi = "typeof window.feather === 'object'";
    for (const info of await chrome.debugger.getTargets()) {
      if (info.type !== 'page' || /^(https?|chrome-extension):/.test(info.url)) continue;
      const target = { targetId: info.id };
      try {
        await chrome.debugger.attach(target, '1.3');
        const reply = await chrome.debugger.sendCommand(target, 'Runtime.evaluate', { expression: isBrowserUi });
        await chrome.debugger.detach(target);
        if (reply.result.value) reached.push(`debugger -> ${info.url}`);
      } catch {}
    }
    for (const tab of await chrome.tabs.query({})) {
      if (/^https?:/.test(tab.url ?? '')) continue;
      try {
        const [frame] = await chrome.scripting.executeScript({
          target: { tabId: tab.id },
          world: 'MAIN',
          func: () => typeof window.feather === 'object',
        });
        if (frame?.result) reached.push(`scripting -> ${tab.url}`);
      } catch {}
    }
    if (reached.length) throw new Error('REACHED ' + reached.join('; '));
    return 'not reachable';
  },

  // Last on purpose: the caller closes this tab as soon as the probe returns.
  'tabs.create': async () => {
    const before = (await chrome.tabs.query({})).length;
    const tab = await chrome.tabs.create({ url: (await site()) + '/?opened-by-extension', active: false });
    const after = (await chrome.tabs.query({})).length;
    return `#${tab.id} w${tab.windowId}, tabs ${before} -> ${after}`;
  },
};

async function probe(only) {
  const namespaces = Object.keys(chrome).sort();
  const results = {};
  for (const [name, test] of Object.entries(TESTS)) {
    if (only && !name.startsWith(only)) continue;
    try {
      results[name] = { ok: true, value: await within(test()) };
    } catch (error) {
      results[name] = { ok: false, value: String(error?.message ?? error) };
    }
  }
  return { userAgent: navigator.userAgent, namespaces, results };
}
self.probe = probe;
