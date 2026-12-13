'use strict';
// Presentation preferences stay local to this browser.
const preferences = (() => {
  const root = document.getElementById('preferences-view');
  const repository = 'https://github.com/jackie-cqz/HarnessMesh';
  function make(tag, cls, text) {
    const item = document.createElement(tag);
    item.className = cls;
    if (text != null) item.textContent = text;
    return item;
  }
  function group(label) {
    const section = make('section','pref-group');
    section.append(make('h2','',label));
    root.append(section);
    return section;
  }
  function row(parent, label, ...controls) {
    const item = make('div','pref-row');
    const title = make('span','pref-label',label);
    const fields = make('div','pref-fields');
    fields.append(...controls);
    item.append(title,fields);
    parent.append(item);
    return item;
  }
  function link(label, url) {
    const a = make('a','pref-link',label + ' ↗');
    a.href = repository + url;
    a.target = '_blank';
    a.rel = 'noopener noreferrer';
    return a;
  }
  function action(label, fn) {
    const b = make('button','button secondary',label);
    b.type = 'button';
    b.onclick = fn;
    return b;
  }
  function select(label, options, value, onChange) {
    const control = make('select','pref-select');
    control.setAttribute('aria-label', label);
    for (const [id, name] of options) control.add(new Option(name,id));
    control.value = value;
    control.onchange = () => onChange(control.value);
    return control;
  }
  let checkRelease, version, daemon, appearance;
  function versions(current, running) {
    version = current;
    daemon = running;
    root.querySelector('.pref-version').textContent = current || '—';
    root.querySelector('.pref-daemon').textContent = running || '—';
  }
  function releaseText(tag) {
    if (!tag) return ui('暂无正式发布版本。');
    const parse = value => /^v?(\d+)\.(\d+)\.(\d+)$/.exec(value)?.slice(1).map(Number);
    const latest = parse(tag), current = parse(version);
    if (!latest || !current) return ui`最新发布版本 ${tag}`;
    const diff = latest.map((v,i) => v-current[i]).find(Boolean) || 0;
    if (diff > 0) return ui`有新版本 ${tag}`;
    return diff ? ui`当前构建高于发布版本 ${tag}` : ui('已是最新发布版本。');
  }
  function render() {
    root.replaceChildren();
    const general = group(ui('通用'));
    const lang = select(ui('界面语言'), [
      ['system',ui('跟随系统')], ['zh-CN',ui('简体中文')], ['en','English']
    ],ui.choice, ui.select);
    lang.id = 'pref-language';
    row(general,ui('界面语言'),lang);
    appearance = select(ui('外观'),[['light',ui('浅色')],['dark',ui('深色')]],
      document.documentElement.dataset.theme, value => {
        document.querySelector('input[name="panel-theme"][value="'+value+'"]').click();
      });
    appearance.id = 'pref-theme';
    row(general,ui('外观'),appearance);
    const about = group(ui('关于'));
    const result = make('span','pref-message');
    result.setAttribute('role','status');
    const check = action(ui('检查更新'),async () => {
      check.disabled = true;
      result.textContent = ui('正在检查…');
      try { result.textContent = releaseText((await checkRelease()).tag); }
      catch { result.textContent = ui('无法检查更新，请稍后重试。'); }
      finally { check.disabled = false; }
    });
    check.title = ui('仅在点击时向 GitHub 查询正式发布版本');
    check.id = 'pref-update';
    row(about,'HarnessMesh',make('span','pref-version'),check);
    row(about,'Daemon',make('span','pref-daemon'));
    row(about,ui('项目主页'),link('GitHub',''),link(ui('发布记录'),'/releases'));
    about.append(result);
    versions(version,daemon);
  }
  function init({release}) {
    checkRelease = release;
    render();
    document.addEventListener('change', event => {
      if (event.target.name === 'panel-theme') appearance.value = event.target.value;
    });
    document.addEventListener('panel-language',() => {
      const focus = document.activeElement.id;
      render();
      if (focus === 'pref-language') document.getElementById(focus).focus({preventScroll:true});
    });
  }
  return {init,versions};
})();
