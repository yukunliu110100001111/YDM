// Fills elements marked with data-i18n from _locales.
const ext = globalThis.browser ?? globalThis.chrome;

export function t(key, subs) {
  return ext.i18n.getMessage(key, subs) || key;
}

export function localize(root = document) {
  for (const el of root.querySelectorAll("[data-i18n]")) {
    el.textContent = t(el.dataset.i18n);
  }
  document.documentElement.lang = ext.i18n.getUILanguage();
}
