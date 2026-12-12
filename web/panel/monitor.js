'use strict';
// This origin has exactly one data route. No management scripts or local response cache.
(() => {
  const $ = selector => document.querySelector(selector);
  const board = $('#progress-view');
  const sidebar = $('#sidebar-agent-list');
  const filters = [...document.querySelectorAll('.progress-filters button')];
  const accessKey = 'hmesh.monitor.access';
  let access = new URLSearchParams(location.hash.slice(1)).get('access');
  if (location.hash) history.replaceState(null, '', location.pathname);
  try {
    access = access || sessionStorage.getItem(accessKey);
    if (access) sessionStorage.setItem(accessKey, access);
  } catch {}
  let tab = 'active';
  let agentFilter = null;
  let snapshot = null;
  let pending;
  let timer;
  const stateNames = new Map(Object.entries({
    working:'进行中', running:'进行中', pending_approval:'待审批', queued:'排队中',
    claimed:'已接单', checking:'待核对', created:'已创建', stopping:'停止中',
    cancelling:'停止中', blocked:'遇到问题', waiting:'等待', waiting_permission:'待授权',
    waiting_workspace:'等待工作区', waiting_origin_confirmation:'等待来源确认', waiting_input:'等待输入',
    completed:'已完成', done:'已完成', succeeded:'已完成', failed:'失败', cancelled:'已取消',
    closed:'已关闭', rejected:'已拒绝', expired:'已过期', revoked:'已撤权'
  }));
  const deliveries = new Map(Object.entries({
    pending:'等待执行结果', available:'结果可取', notified:'已通知', delivered:'已送达',
    awakened:'已唤醒', blocked:'已阻止', checking:'待核对'
  }));
  const ended = new Set(['done','completed','succeeded','closed','cancelled','rejected','expired','revoked','failed']);
  const active = row => !ended.has(row.status);
  function deliveryLabel(row) {
    if (row.delivery !== 'pending') return deliveries.get(row.delivery) || '未知';
    if (row.status === 'pending_approval') return '尚未投递';
    return active(row) ? '等待执行结果' : '待回传';
  }
  const icons = new Map(Object.entries({
    'pi':['pi.svg'], 'opencode':['opencode.svg','opencode-dark.svg'],
    'codex':['codex.png','codex-dark.png'], 'dsh':['dsh.svg'],
    'claude-code':['claude-code.png'], 'kimi':['kimi.png'], 'minimax':['minimax.png'],
    'hermes':['hermes.png']
  }));

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }
  function icon(name, size) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg','svg');
    const use = document.createElementNS(svg.namespaceURI,'use');
    svg.setAttribute('class','icon '+size);
    svg.setAttribute('aria-hidden','true');
    use.setAttribute('href','#i-'+name);
    svg.append(use);
    return svg;
  }
  function product(row) {
    const kind = (row.client || row.agent).toLowerCase().replace('deepseek harness','dsh').replace('claude code','claude-code');
    const art = el('span','product-icon');
    art.dataset.product = kind;
    const files = icons.get(kind) || [];
    files.forEach((file,i) => {
      const image = el('img', i ? 'product-dark' : 'product-light');
      image.src = '/assets/agent-icons/'+file;
      image.alt = '';
      art.append(image);
    });
    if (!files.length) art.append(icon('bot','xs'));
    return art;
  }
  const agentKey = row => JSON.stringify([row.target,row.agent]);
  function directory() {
    const focused = document.activeElement;
    const parent = focused.closest('.sidebar-computer')?.dataset.name;
    let restore;
    const collapsed = new Set([...sidebar.querySelectorAll('details:not([open])')].map(node => node.dataset.name));
    const entries = new Map(snapshot.computers.map(computer => [computer.name,{...computer, agents:new Map()}]));
    for (const row of snapshot.rows) {
      if (row.agent === 'Agent' && (row.kind === 'task' || row.kind === 'native')) continue;
      if (!entries.has(row.target)) entries.set(row.target,{name:row.target,status:'checking',agents:new Map()});
      entries.get(row.target).agents.set(agentKey(row),row);
    }
    if (!snapshot.rows.some(row => agentKey(row) === agentFilter)) agentFilter = null;
    const tree = document.createDocumentFragment();
    for (const {name,status,agents} of entries.values()) {
      const group = el('details','sidebar-computer');
      group.open = !collapsed.has(name);
      group.dataset.name = name;
      const label = el('summary','sidebar-computer-label');
      if (parent === name && focused.matches('summary')) restore = label;
      const state = el('span','sidebar-peer-status',status === 'local' ? '本机' : status === 'online' ? '在线' : '待核对');
      state.dataset.status = status;
      const display = el('span','sidebar-entry-label',name);
      display.title = name;
      label.append(icon('chevron-right','xs'),icon('monitor','sm'),display,state);
      const children = el('div','sidebar-agent-children');
      for (const [key,row] of [...agents].sort((a,b) => a[1].agent.localeCompare(b[1].agent))) {
        const select = el('button','sidebar-agent');
        if (parent === name && focused.title === row.agent) restore = select;
        select.title = row.agent;
        select.setAttribute('aria-current',String(key === agentFilter));
        select.append(product(row),el('span','sidebar-entry-label',row.agent));
        select.onclick = () => {
          agentFilter = key === agentFilter ? null : key;
          if (agentFilter) tab = snapshot.rows.some(item => agentKey(item) === key && active(item)) ? 'active' : 'recent';
          render();
        };
        children.append(select);
      }
      if (!agents.size) children.append(el('div','sidebar-agent-empty',status === 'checking' ? '暂时无法读取' : '暂无可见进展'));
      group.append(label,children);
      tree.append(group);
    }
    sidebar.replaceChildren(tree);
    restore?.focus({preventScroll:true});
  }

  function metric(usage,key) {
    const value = usage?.turn?.[key];
    if (!Number.isSafeInteger(value) || value < 0) return '未知';
    const covered = usage.coverage[key];
    const partial = covered > 0 && covered < usage.counted_records ? '（'+covered+'/'+usage.counted_records+' 条）' : '';
    return value.toLocaleString()+partial;
  }
  function receipt(row) {
    const panel = el('div','monitor-receipt');
    if (row.summary && row.summary !== row.preview) {
      panel.append(el('div','context-label',row.kind === 'report' ? 'Agent 上报' : '执行摘要'),
        el('p','progress-summary',row.summary));
    }
    if (row.preview) panel.append(el('div','context-label','最近回复'),el('p','progress-reply',row.preview));
    if (row.status === 'pending_approval') panel.append(el('p','progress-summary','正在等待执行电脑的用户确认。'));
    if (!panel.childElementCount) panel.append(el('p','progress-summary','暂无可查看的回复。'));

    const facts = el('dl','monitor-facts');
    function fact(label,value,cls) {
      const pair = el('div',cls);
      pair.append(el('dt','',label),el('dd','',value));
      facts.append(pair);
    }
    if (row.source && tab !== 'delegated') fact('来源',row.source);
    if (row.mode) fact('执行方式',({live:'在线会话',create:'项目中新建',resume:'恢复原会话',default:'默认目录新建'})[row.mode] || row.mode);
    if (row.delivery) fact('回传',deliveryLabel(row));
    const usage = row.usage;
    // Collapse a wholly absent measurement. Zeroes and partial coverage are meaningful.
    if (Number.isSafeInteger(usage?.model_calls) || usage?.costs?.length ||
        Object.values(usage?.turn || {}).some(Number.isSafeInteger)) {
      fact('Token',metric(usage,'total_tokens'));
      if (Number.isSafeInteger(usage.model_calls)) fact('模型调用',usage.model_calls);
      fact('输入 / 输出',[metric(usage,'input_tokens'),metric(usage,'output_tokens')].join(' / '));
      fact('缓存读 / 写',[metric(usage,'cached_read_tokens'),metric(usage,'cached_write_tokens')].join(' / '));
      fact('费用',usage.costs?.map(c => c.amount.toLocaleString(undefined,{maximumSignificantDigits:8})+' '+c.currency).join(' · ') || '未知');
    } else {
      fact('用量与费用','暂无数据');
    }
    if (row.request_id) fact(row.kind === 'task' ? '任务 ID' : '原请求',row.request_id,'request');
    panel.append(facts);
    return panel;
  }

  function rowView(row, open) {
    const details = el('details','progress-row');
    details.dataset.key = row.key;
    details.open = open;
    const state = row.phase || row.status;
    const paused = state.startsWith('waiting') || state === 'pending_approval' || state === 'checking';
    const failed = ['blocked','failed','revoked','rejected'].includes(state);
    details.dataset.state = failed ? 'blocked' : paused ? 'waiting' : state;
    const color = failed ? 'bad' : paused ? 'warn' : active(row) ? 'live' : ['completed','succeeded','done'].includes(state) ? 'good' : 'muted';
    const summary = el('summary');
    const main = el('span','progress-row-main');
    const title = el('span','progress-title',row.title || (row.kind === 'task' ? '单轮任务' : '原生会话'));
    title.title = title.textContent;
    const meta = el('span','progress-meta');
    const agent = el('span','progress-agent');
    agent.append(product(row),document.createTextNode(row.agent));
    meta.append(agent);
    if (row.updated_at) {
      const date = new Date(row.updated_at*1000);
      meta.append(el('span','time',date.toLocaleString('zh-CN',{month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit'})));
    }
    if (row.delivery) meta.append(el('span','monitor-brief',deliveryLabel(row)));
    main.append(title,meta);
    const action = el('span','row-action');
    action.append(el('span','',row.request_id ? '回执' : '摘要'),icon('chevron-right','sm'));
    summary.append(main,el('span','progress-state '+color,stateNames.get(state) || '待核对'),action);
    details.append(summary,receipt(row));
    return details;
  }

  function emptyState(message,hint) {
    const node = el('div','empty',message);
    node.append(el('small','',hint));
    return node;
  }

  function scopeTitle(agent) {
    const all = $('nav button');
    all.classList.toggle('selected',!agent);
    if (agent) all.removeAttribute('aria-current');
    else all.setAttribute('aria-current','page');
    $('#page-title').textContent = agent ? agent+' 的进展' : '运行与进展';
  }

  function render() {
    if (!snapshot) return;
    const opened = new Set([...board.querySelectorAll('details[open]')].map(row => row.dataset.key));
    const focusKey = document.activeElement.closest('.progress-row')?.dataset.key;
    directory();
    const local = snapshot.computers[0].name;
    const rows = snapshot.rows.filter(row => !agentFilter || agentFilter === agentKey(row));
    scopeTitle(agentFilter && rows[0]?.agent);
    const groups = {active:rows.filter(active),recent:rows.filter(row => !active(row)),delegated:rows.filter(row => row.source && row.request_id)};
    for (const filter of filters) {
      const current = filter.dataset.view === tab;
      filter.classList.toggle('selected',current);
      filter.setAttribute('aria-pressed',String(current));
    }
    filters[0].textContent = '当前任务'+(groups.active.length ? ' '+groups.active.length : '');
    const counts = new Map();
    for (const row of groups.active) {
      const label = stateNames.get(row.phase||row.status) || '待核对';
      counts.set(label,(counts.get(label)||0)+1);
    }
    $('#counts').textContent = tab === 'active'
      ? [...counts].map(([label,count]) => count+' 项'+label).join(' · ')
      : groups[tab].length+' 项';
    const notices = [];
    if (snapshot.native_unavailable) notices.push('原生委派状态待核对');
    if (snapshot.tasks_unavailable) notices.push('单轮任务状态待核对');
    if (snapshot.omitted) notices.push('另有 '+snapshot.omitted+' 项未显示');
    for (const peer of snapshot.computers) if (peer.status === 'checking') notices.push(peer.name+' 状态待核对');
    $('#notice').textContent = notices.join(' · ');

    const delegated = tab === 'delegated';
    const grouped = new Map();
    for (const row of groups[tab]) {
      const key = JSON.stringify([row.target,row.project,delegated ? row.source : null]);
      if (!grouped.has(key)) grouped.set(key,[]);
      grouped.get(key).push(row);
    }
    const content = document.createDocumentFragment();
    const entries = [...grouped.values()].sort(([a],[b]) => Number(b.target===local)-Number(a.target===local));
    for (const items of entries) {
      const {source,target,project} = items[0];
      const group = el('section','progress-computer');
      const heading = el('h2','progress-computer-name');
      heading.append(icon('monitor','sm'));
      if (delegated) heading.append(el('span','',source),icon('chevron-right','sm'));
      heading.append(el('span','',target));
      if (project) heading.append(el('span','progress-project',project));
      const list = el('div','progress-list');
      for (const row of items) list.append(rowView(row,opened.has(row.key)));
      group.append(heading,list);
      content.append(group);
    }
    if (!grouped.size) {
      const message = {active:'暂无进行中的任务',recent:'暂无近期结果',delegated:'暂无可见的委派关系'}[tab];
      const hint = agentFilter ? '点击左侧「全部进展」查看其他 Agent。' :
        tab === 'active' ? '任务开始后会自动显示在这里。' : '有新记录时会自动更新。';
      content.append(emptyState(message,hint));
    }
    board.replaceChildren(content);
    if (focusKey) [...board.querySelectorAll('details')].find(row => row.dataset.key === focusKey)?.firstElementChild.focus({preventScroll:true});
  }


  // Discard the entire previous projection on any failed read. A hidden or
  // restored tab must receive a fresh permission check before showing text.
  function clear(disconnected = false) {
    clearTimeout(timer);
    pending?.abort();
    pending = null;
    snapshot = null;
    agentFilter = null;
    scopeTitle(null);
    sidebar.replaceChildren();
    board.replaceChildren(disconnected
      ? emptyState('连接已断开，状态待核对。','已隐藏上一次的回执。点击右上角刷新，重新核对权限。')
      : el('div','empty','正在读取进展…'));
    $('#notice').textContent = '';
    $('#counts').textContent = '';
    filters[0].textContent = '当前任务';
    $('#sync-state').textContent = !access ? '未授权' : disconnected ? '未连接' : '连接中';
  }
  async function refresh() {
    if (pending || document.hidden) return;
    clearTimeout(timer);
    $('#app').hidden = !access;
    $('#access-gate').hidden = !!access;
    if (!access) {
      $('#sync-state').textContent = '未授权';
      return;
    }
    const current = new AbortController();
    pending = current;
    const timeout = setTimeout(() => current.abort(),7000);
    try {
      const response = await fetch('/api/monitor',{headers:{Authorization:'Bearer '+access},cache:'no-store',signal:current.signal});
      if (pending !== current) return;
      if (response.status === 401) {
        access = '';
        try { sessionStorage.removeItem(accessKey); } catch {}
        $('#app').hidden = true;
        $('#access-gate').hidden = false;
      }
      if (!response.ok) throw Error('unavailable');
      const next = await response.json();
      if (pending !== current) return;
      next.rows.sort((a,b) => b.updated_at - a.updated_at);
      for (const row of next.rows) {
        if (row.agent === 'pi') row.agent = 'Pi';
        if (row.agent === 'dsh') row.agent = 'DeepSeek Harness';
      }
      // Don't reset keyboard focus or text selection for a timestamp-only poll.
      if (snapshot) snapshot.observed_at = next.observed_at;
      const changed = JSON.stringify(snapshot) !== JSON.stringify(next);
      snapshot = next;
      if (changed) render();
      $('#sync-state').textContent = '已同步 · 3 秒刷新';
    } catch {
      if (pending === current) clear(true);
    } finally {
      clearTimeout(timeout);
      if (pending === current) pending = null;
      if (!pending && !document.hidden && access) timer = setTimeout(refresh,3000);
    }
  }
  filters.forEach(button => button.onclick = () => {if (snapshot) {tab = button.dataset.view;render();}});
  function home() { if (snapshot) {tab = 'active';agentFilter = null;render();} }
  $('nav button').onclick = home;
  $('.brand').onclick = event => { event.preventDefault();home(); };
  $('#refresh').onclick = refresh;
  document.addEventListener('visibilitychange',() => document.hidden ? clear() : refresh());
  window.addEventListener('pagehide',() => clear());
  window.addEventListener('pageshow',event => { if (event.persisted) refresh(); });
  window.addEventListener('offline',() => clear(true));
  window.addEventListener('online',refresh);
  refresh();
})();
