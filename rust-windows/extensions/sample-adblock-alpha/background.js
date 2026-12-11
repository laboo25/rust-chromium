chrome.runtime.onInstalled.addListener(() => {
  chrome.storage.local.set({ blockedCount: 0, shieldEnabled: true });
});

chrome.declarativeNetRequest.onRuleMatchedDebug?.addListener(() => {
  chrome.storage.local.get(["blockedCount"], (data) => {
    const next = (data.blockedCount || 0) + 1;
    chrome.storage.local.set({ blockedCount: next });
  });
});
