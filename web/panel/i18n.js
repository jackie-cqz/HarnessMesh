'use strict';
// Only application literals enter the dictionary. Interpolations, records, paths,
// replies and other runtime data are never looked up or interpreted as markup.
const ui = (() => {
  const storage = 'hmesh.panel.language.v1';
  const choices = ['system', 'zh-CN', 'en'];
  const redraw = [];
  let choice = 'system';
  try {
    const saved = localStorage.getItem(storage);
    if (choices.includes(saved)) choice = saved;
  } catch {}
  function locale() {
    return choice === 'system'
      ? (/^zh(?:-|$)/i.test(navigator.language) ? 'zh-CN' : 'en')
      : choice;
  }
  function translate(source, ...values) {
    const key = typeof source === 'string' ? source : source.join('{}');
    const pattern = translate.locale === 'en' && Object.hasOwn(english, key) ? english[key] : key;
    if (!values.length) return pattern;
    let index = 0;
    return pattern.replace(/\{\}/g, () => String(values[index++]));
  }
  // Refresh module-level labels without reloading the tab or resetting a draft.
  translate.catalog = build => {
    const labels = build();
    redraw.push(() => {
      const next = build();
      if (labels instanceof Map) {
        labels.clear();
        for (const [key, value] of next) labels.set(key, value);
      } else Object.assign(labels, next);
    });
    return labels;
  };
  function apply() {
    translate.locale = locale();
    translate.choice = choice;
    document.documentElement.lang = translate.locale;
    for (const update of redraw) update();
    document.dispatchEvent(new Event('panel-language'));
  }
  translate.select = value => {
    if (!choices.includes(value)) return;
    choice = value;
    try { localStorage.setItem(storage, value); } catch {}
    apply();
  };
  // This deferred script runs before the application. Bind only the original
  // static markup, never nodes later inserted by the daemon or an agent.
  translate.locale = locale();
  translate.choice = choice;
  document.documentElement.lang = translate.locale;
  function bind(original, write) {
    const key = original.trim();
    if (!Object.hasOwn(english, key)) return;
    const render = () => write(original.replace(key, () => translate(key)));
    render();
    redraw.push(render);
  }
  const nodes = document.createTreeWalker(document.documentElement, NodeFilter.SHOW_TEXT);
  while (nodes.nextNode()) {
    const text = nodes.currentNode;
    bind(text.data, value => { text.data = value; });
  }
  for (const attr of ['aria-label', 'title', 'placeholder', 'alt']) {
    for (const el of document.querySelectorAll('[' + attr + ']')) {
      bind(el.getAttribute(attr), value => el.setAttribute(attr, value));
    }
  }
  window.addEventListener('languagechange', () => { if (choice === 'system') apply(); });
  window.addEventListener('storage', event => {
    if (event.key === storage && choices.includes(event.newValue)) {
      choice = event.newValue;
      apply();
    }
  });
  return translate;
})();
