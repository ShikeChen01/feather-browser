// Runs in every page. Leaves its findings on <html> so an outside tool can
// read them, and wakes the service worker with a message.
const root = document.documentElement;
root.setAttribute(
  'data-feather-probe',
  JSON.stringify({ id: chrome.runtime.id, namespaces: Object.keys(chrome).sort() })
);
chrome.runtime
  .sendMessage({ from: 'content', url: location.href })
  .then((reply) => root.setAttribute('data-feather-probe-reply', JSON.stringify(reply)))
  .catch((error) => root.setAttribute('data-feather-probe-reply', 'ERROR ' + error));

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  sendResponse({ from: 'content', title: document.title, got: message });
});
