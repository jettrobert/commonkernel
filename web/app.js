// The browser owns DOM, scrolling and text drafts. The Rust App owns the view stack,
// selection, data and every decision. Recorded text is always inserted as text nodes.
const root = document.getElementById('app');
const errorBox = document.getElementById('error');
let state, signature = '', pending = 0, queue = Promise.resolve();
const drafts = new Map(), scrolls = new Map();

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false && !key.startsWith('aria-')) continue;
    if (key === 'class') node.className = value;
    else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else if (key === 'text') node.textContent = value;
    else node.setAttribute(key, value === true && !key.startsWith('aria-') ? '' : String(value));
  }
  for (const child of children.flat(Infinity)) {
    if (child !== null && child !== undefined && child !== false)
      node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}
function btn(label, action, attrs = {}) { return el('button', { type: 'button', onclick: action, ...attrs }, label); }
function fail(error) { errorBox.hidden = false; errorBox.textContent = error.message || String(error); }
async function json(response) {
  const body = await response.json();
  if (!response.ok) throw new Error(body.error || `HTTP ${response.status}`);
  return body;
}
function send(op, { follow = false } = {}) {
  const scope = state.scope, guard = state.guard;
  pending++;
  const task = queue.then(async () => {
    const next = await json(await fetch('/api/command', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ scope, guard, ...op }),
    }));
    errorBox.hidden = true;
    paint(next, follow);
    return next;
  });
  queue = task.catch(fail).finally(() => pending--);
  return task;
}
const key = (value, follow = false) => send({ op: 'key', key: value }, { follow }).catch(() => {});
function rich(data, className = 'document') {
  const box = el('div', { class: className });
  for (const line of data || []) {
    box.append(el('div', { class: 'rich-line' }, line.map(s => el('span', {
      class: `${s.tone || ''}${s.bold ? ' rich-bold' : ''}${s.italic ? ' rich-italic' : ''}`,
    }, s.text))));
  }
  return box;
}
function section(title, ...content) { return el('section', { class: 'text-section' }, el('h3', {}, title), content); }
function table(data, { selectOnly = false } = {}) {
  if (!data) return el('div');
  const wrap = el('div', { class: 'table-wrap scroll', 'data-scroll': `table-${data.pane}` });
  const grid = el('table', { class: 'data-table', 'aria-label': data.headers.join(', ') });
  grid.append(el('thead', {}, el('tr', {}, data.headers.map((name, i) => el('th', {
    scope: 'col', class: data.numeric.includes(i) ? 'numeric' : '',
  }, name)))));
  const body = el('tbody');
  for (const row of data.rows) {
    const selected = row.id === data.selected;
    const tr = el('tr', {
      class: selected ? 'selected' : '', 'aria-selected': selected,
      'data-row': row.id, 'data-pane': data.pane,
      onclick: () => send({ op: 'select', pane: data.pane, row: row.id, open: !selectOnly }).catch(() => {}),
      ondblclick: selectOnly && state.kind !== 'report'
        ? () => send({ op: 'select', pane: data.pane, row: row.id, open: true }).catch(() => {}) : undefined,
    });
    row.cells.forEach((cell, i) => {
      const lastContent = !data.numeric.includes(i) && (i === row.cells.length - 1 || (data.headers[i + 1] === 'Raw'));
      const td = el('td', { class: `${cell.tone || ''} ${data.numeric.includes(i) ? 'numeric' : ''} ${lastContent ? 'event-cell' : ''} ${i === 0 ? 'name-cell' : ''}` });
      const content = el('div', {}, cell.text);
      if (row.depth && i === 1) content.style.paddingLeft = `${row.depth * 20}px`;
      if (cell.body) content.append(el('div', { class: 'cell-body' }, cell.body));
      td.append(content);
      tr.append(td);
    });
    body.append(tr);
  }
  grid.append(body); wrap.append(grid);
  if (!data.total) wrap.append(el('div', { class: 'empty' }, state.kind === 'cockpit' && state.pane === 'Waiting' ? 'Nothing waiting' : '—'));
  if (data.total > 200) wrap.append(el('div', { class: 'pager' },
    btn('←', () => send({ op: 'page', pane: data.pane, delta: -1 }).catch(() => {}), { disabled: data.start === 0, 'aria-label': 'Previous page' }),
    `${data.start + 1}–${Math.min(data.start + 200, data.total)} / ${data.total}`,
    btn('→', () => send({ op: 'page', pane: data.pane, delta: 1 }).catch(() => {}), { disabled: data.start + 200 >= data.total, 'aria-label': 'Next page' }),
  ));
  return wrap;
}
function controls(items) {
  return el('div', { class: 'controls' }, (items || []).map(c => btn(c.label, () => key(c.key), { 'data-key': c.key })));
}
function fieldList(fields) {
  return el('dl', { class: 'event-fields' }, fields.flatMap(([name, value]) => [el('dt', {}, name), el('dd', {}, value)]));
}
function waitingDetail(item, compact = false) {
  if (!item) return el('div', { class: 'empty' }, 'Nothing waiting');
  const box = el('div', { class: compact ? 'waiting-detail scroll' : 'answer-reading', 'data-scroll': 'waiting-detail' });
  if (compact) box.append(el('h2', {}, `${item.agent} · ${item.service} ${item.tool}`));
  if (item.question) box.append(el('p', { class: 'question' }, item.reason));
  else if (item.reason) box.append(section('Why', el('p', {}, item.reason)));
  if (item.recheck) box.append(el('p', { class: 'amber' }, `⟲ ${item.recheck}`));
  if (item.carriedFrom) box.append(el('p', { class: 'muted' }, `↩ ${item.carriedFrom}`));
  if (item.context) box.append(section('Context', el('p', {}, item.context)));
  if (item.reviews.length) box.append(section('Review', item.reviews.map(t => el('p', { class: 'teal' }, t))));
  if (!item.question) box.append(rich(item.arguments));
  if (!item.question && !item.access) {
    const madeCase = item.case && Object.keys(item.case).length;
    if (!madeCase) box.append(el('p', { class: 'amber' }, 'No case recorded'));
    else for (const [name, value] of Object.entries(item.case)) {
      box.append(section(name.charAt(0).toUpperCase() + name.slice(1), el('p', {}, Array.isArray(value) ? value.map(v => `• ${v}`).join('\n') : typeof value === 'string' ? value : JSON.stringify(value))));
    }
  }
  if (item.batch) box.append(el('p', { class: 'amber' }, `▤ ${item.calls} calls`));
  for (const [from, text] of item.thread) box.append(section(from, el('p', {}, text)));
  return box;
}
function cockpit(v, main) {
  const tabs = el('div', { class: 'tabs', role: 'tablist', 'aria-label': 'Cockpit pane' },
    ['Contributions', 'Log', 'Deliverable', 'Waiting'].map(name => btn(name === 'Waiting' && v.waitingCount ? `Waiting · ${v.waitingCount}` : name,
      () => send({ op: 'pane', name }).catch(() => {}), { role: 'tab', 'aria-selected': name === v.pane, class: name === v.pane ? 'active' : '', disabled: name === 'Deliverable' && !v.deliverable })));
  main.append(el('div', { class: 'cockpit-title' }, el('h1', {}, v.title), tabs));
  const left = el('section', { class: `pane agents ${!v.feed ? 'active' : ''}` }, el('h2', {}, `Agents & sub-swarms · ${v.totals.agents}`), table(v.agents));
  const right = el('section', { class: `pane ${v.feed ? 'active' : ''}` });
  if (v.pane === 'Log') right.append(el('div', { class: 'filters' }, ['Agents', 'Writes & reads', 'Research', 'Problems'].map((label, i) => btn(`${v.filters[i] ? '■' : '□'} ${label}`, () => key(String(i + 1)), { 'aria-pressed': v.filters[i] }))));
  if (v.pane === 'Deliverable') {
    right.append(el('h2', {}, v.deliverable.name), el('div', { class: 'scroll', 'data-scroll': 'deliverable' }, rich(v.deliverable.lines)));
  } else if (v.pane === 'Waiting') {
    right.append(el('h2', {}, `Waiting for you · ${v.waitingCount}`), el('div', { class: 'waiting-list scroll', 'data-scroll': 'waiting-list' }, table(v.table, { selectOnly: true })));
    if (v.detail) {
      const detail = waitingDetail(v.detail, true);
      detail.append(el('div', { class: 'actions' }, btn('Open · Enter', () => key('Enter')), btn(`${v.detail.question ? 'Answer' : v.detail.access ? 'Grant' : v.detail.batch ? `Approve ${v.detail.calls}` : 'Approve'} · y`, () => key('y'), { disabled: !!v.detail.recheck }), btn('Reject · n', () => key('n')), btn('Note · t', () => key('t'))));
      right.append(detail);
    }
  } else { right.append(el('h2', {}, `Contributions · ${v.table.total}`), table(v.table)); }
  if (v.pane === 'Log') right.append(table(v.table));
  main.append(el('div', { class: 'cockpit-panes' }, left, right));
  const t = v.totals;
  const spend = el('section', { class: 'total' }, el('small', {}, 'Spent'), el('div', { class: 'amber' }, `${t.spent}${t.limit ? ` / ${t.limit}` : ''} · ${t.credits} credits`));
  if (t.fraction !== null) {
    const bar = el('div', { class: 'spendbar' }, el('span'));
    bar.style.setProperty('--amount', `${Math.max(0, Math.min(1, t.fraction)) * 100}%`); spend.append(bar);
  }
  main.append(el('div', { class: 'totals' }, spend, el('section', { class: 'total' },
    el('div', {}, `${t.agents} agents · ${t.running} running · ${t.spawned} spawned`),
    el('small', {}, `${t.searches} searches · ${t.fetches} fetches · ${t.writes} writes · ${t.elapsed} · ${t.live ? 'Live' : 'Ended'}`))));
}
function intervals(v) {
  const d = v.intervals, strip = el('div', { class: 'timeline-strip', 'aria-label': 'Process lifetime' });
  const start = Number(d.start), span = Math.max(1, Number(d.end) - start);
  strip.append(el('div', { class: 'timeline-labels' }, el('span', {}, time(start)), el('span', {}, time(Number(d.end)))));
  for (const t of d.turns) {
    const b = btn('', () => send({ op: 'select', pane: 'main', row: String(t.n), open: false }).catch(() => {}), {
      class: `interval ${v.table.selected === String(t.n) ? 'active' : ''}`, 'aria-label': `Turn ${t.n}`, title: `Turn ${t.n}`,
    });
    b.style.setProperty('--left', `${(Number(t.start) - start) / span * 100}%`);
    b.style.setProperty('--width', `${(Number(t.end) - Number(t.start)) / span * 100}%`); strip.append(b);
  }
  return strip;
}
function time(ns) { const ms = Math.floor(ns / 1e6); return `${String(Math.floor(ms / 60000)).padStart(2, '0')}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}.${String(ms % 1000).padStart(3, '0')}`; }
function laneView(v, main) {
  const start = Number(v.laneRows[0]?.start || 0), span = Math.max(1, Number(v.laneRows[0]?.end || 0) - start);
  const chart = el('div', { class: 'lanes' });
  for (const lane of v.laneRows) {
    const track = el('div', { class: 'lane-track' }, el('div', { class: 'lane-rule' }));
    for (const p of lane.points) {
      const point = btn('●', () => send({ op: 'select', pane: 'main', row: p.row, open: false }).catch(() => {}), { class: `lane-event ${p.selected ? 'active' : ''}`, 'aria-label': `${lane.label} · ${time(Number(p.time))}`, title: `${time(Number(p.time))}${p.count > 1 ? ` · ${p.count} events` : ''}` });
      point.style.setProperty('--left', `${(Number(p.time) - start) / span * 100}%`); track.append(point);
    }
    chart.append(el('div', { class: 'lane' }, el('span', {}, lane.label), track));
  }
  main.append(chart, el('div', { class: 'lane-inspector scroll', 'data-scroll': 'inspector' }, btn('Open event · Enter', () => key('Enter')), rich(v.inspector)));
}
function detail(v, main) {
  const content = el('div', { class: 'content scroll detail-flow', 'data-scroll': 'detail' },
    v.context?.length ? rich(v.context) : null,
    fieldList(v.fields), el('hr', { class: 'rule' }), section('Payload', el('pre', { class: 'payload' }, v.payload)),
    el('div', { class: 'rawbar' }, el('h2', {}, `Raw · ${v.rawTotal} bytes${v.rawShown < v.rawTotal ? ` · ${v.rawShown} shown` : ''}`), el('a', { href: '/api/raw', download: 'event.bin' }, 'Download raw')),
    rich(v.raw, 'raw'));
  main.append(content);
}
function draftID(v) { return `${v.scope}|${v.guard}|${v.input?.prompt || 'answer'}`; }
function editor(v, tray = false) {
  const id = draftID(v), serverText = tray ? v.input.text : v.text;
  const box = el('div', { class: tray ? 'input-tray editor-box' : 'editor-box' });
  const label = tray ? v.input.prompt : v.item.access ? 'Connection name' : v.item.question ? 'Your words' : 'Note or reason';
  const editorID = tray ? 'input-editor' : 'answer-editor';
  const input = el('textarea', { class: 'editor', id: editorID, 'aria-label': label, rows: 2, oninput: e => drafts.set(id, e.target.value) });
  input.value = drafts.has(id) ? drafts.get(id) : serverText;
  box.append(el('label', { for: editorID }, label), input, el('div', { class: 'actions' },
    btn('Cancel · Esc', () => key('Escape')), btn('Send · Enter', () => submit())));
  return box;
}
async function submit() {
  const input = document.querySelector('.input-tray .editor') || document.querySelector('.editor');
  if (!input) return;
  try {
    const id = draftID(state), text = input.value;
    await send({ op: 'text', text });
    await send({ op: 'key', key: 'Enter' });
    if (!state.input && state.kind !== 'answer') drafts.delete(id);
  } catch { /* The server error stays visible and the local draft is retained. */ }
}
function answer(v, main) {
  const reading = waitingDetail(v.item);
  for (const [name, text] of v.refs) reading.append(section(`board / ${name}`, el('p', {}, text)));
  reading.append(el('div', { class: 'options', role: 'radiogroup', 'aria-label': 'Answer' }, v.options.map((option, i) => btn([
    el('span', { 'aria-hidden': true }, v.option === i ? '◉' : '○'), el('span', {}, !v.item.question ? (i === 1 ? 'Reject' : v.item.access ? 'Grant access' : v.item.batch ? `Approve ${v.item.calls} calls` : 'Approve') : option),
  ], () => send({ op: 'option', index: i }).catch(() => {}), { class: `option ${v.option === i ? 'active' : ''}`, role: 'radio', 'aria-checked': v.option === i }))));
  main.append(el('div', { class: 'answer-scroll scroll', 'data-scroll': 'answer' }, reading), editor(v));
}
function report(v, main) {
  const page = el('section', { class: 'report-page scroll', 'data-scroll': 'report-page' });
  if (v.page) page.append(el('h2', {}, v.page.name), rich(v.page.lines), controls(v.page.marks));
  main.append(el('div', { class: 'report-panes' }, el('nav', { class: 'report-pages', 'aria-label': 'Report pages' }, table(v.table, { selectOnly: true })), page));
}
function hint(v) {
  if (v.input) return 'Enter Send · Esc Cancel';
  if (v.kind === 'answer') return '↑ ↓ Option · Tab Next waiting · Enter Send & advance · ? Ask agent · Esc Back';
  if (v.kind === 'cockpit') return '↑ ↓ Move · Enter Open · Tab Pane · l Log · v Deliverable · x Waiting · a Actors · X Stop';
  if (v.kind === 'agent') return '↑ ↓ Move · Enter Trace · o Output · r Read & wrote · k Knowledge · t Conversation · Esc Back';
  if (v.kind === 'trace') return v.lanes ? '← → Time · ↑ ↓ Lane · Enter Event · l List · m Mechanics · Esc Back' : '↑ ↓ Move · Enter Open · r Read & wrote · l Lanes · m Mechanics · Esc Back';
  if (v.kind === 'detail') return '↑ ↓ Scroll · PgUp / PgDn · x Text / hex · w Wrap · Esc Back';
  if (v.kind === 'report') return '↑ ↓ Page · ← → Day · r Re-run · Esc Back';
  if (v.kind === 'text') return '↑ ↓ Scroll · PgUp / PgDn · w Wrap · Esc Back';
  return '↑ ↓ Move · Enter Open · PgUp / PgDn · Esc Back';
}
function paint(v, follow = false) {
  const sig = JSON.stringify(v);
  if (signature === sig && !follow) return;
  const previous = state, focused = document.activeElement;
  const focusKey = focused?.dataset?.key;
  const editorFocus = focused?.classList?.contains('editor');
  const editorID = editorFocus ? focused.id : null;
  const cursor = editorFocus ? [focused.selectionStart, focused.selectionEnd] : null;
  if (previous) scrolls.set(previous.scope, new Map([...document.querySelectorAll('[data-scroll]')].map(n => [n.dataset.scroll, [n.scrollLeft, n.scrollTop]])));
  state = v; signature = sig;
  document.title = `${v.title} · Common Kernel`;
  const shell = el('div', { class: `shell ${v.wrap ? '' : 'nowrap'}` });
  shell.append(el('header', { class: 'topbar' }, el('div', {}, el('span', { class: 'brand' }, 'commonkernel'), el('span', { class: 'source' }, v.source)), el('div', { class: 'summary' }, v.summary)));
  const crumbs = el('nav', { class: 'breadcrumbs', 'aria-label': 'Breadcrumb' });
  for (const [i, c] of v.breadcrumbs.entries()) {
    if (i) crumbs.append(el('span', { 'aria-hidden': true }, '›'));
    crumbs.append(btn(c.label, () => send({ op: 'back', depth: c.depth }).catch(() => {}), { 'aria-current': i === v.breadcrumbs.length - 1 ? 'page' : undefined }));
  }
  shell.append(crumbs);
  const main = el('main', { class: 'view' });
  if (v.kind !== 'cockpit') main.append(el('div', { class: 'titlebar' }, el('h1', {}, v.title), controls(v.controls)));
  if (v.kind === 'cockpit') cockpit(v, main);
  else if (v.kind === 'answer') answer(v, main);
  else if (v.kind === 'report') report(v, main);
  else if (v.kind === 'detail') detail(v, main);
  else if (v.kind === 'text') main.append(el('div', { class: 'content scroll', 'data-scroll': 'text' }, rich(v.lines)));
  else {
    if (v.subtitle) main.append(typeof v.subtitle === 'string' ? el('div', { class: 'subtitle' }, v.subtitle) : rich(v.subtitle, 'subtitle'));
    if (v.kind === 'agent') main.append(intervals(v));
    if (v.kind === 'trace' && v.lanes) laneView(v, main);
    else main.append(table(v.kind === 'actors' && v.configOpen ? v.config : v.table));
  }
  shell.append(main, el('footer', { class: 'footer' }, el('span', {}, hint(v)), v.notice ? el('span', { class: 'notice', role: 'status' }, v.notice) : null));
  if (v.kind === 'cockpit') {
    const more = controls(v.controls); more.classList.add('cockpit-actions');
    shell.querySelector('.footer').append(more);
  }
  if (v.input) shell.append(editor(v, true));
  if (v.confirm) shell.append(el('div', { class: 'stop-tray' }, el('strong', { class: 'red' }, 'Stop'),
    v.confirm.agent ? btn(`Stop ${v.confirm.agent} + children · a`, () => key('a'), { class: 'red' }) : null,
    btn('Stop run · r', () => key('r'), { class: 'red' }), btn('Close run · c', () => key('c')), btn('Cancel · Esc', () => key('Escape'))));
  root.replaceChildren(shell);
  for (const n of document.querySelectorAll('[data-scroll]')) {
    const pos = scrolls.get(v.scope)?.get(n.dataset.scroll); if (pos) { n.scrollLeft = pos[0]; n.scrollTop = pos[1]; }
  }
  if (follow) {
    const pane = v.kind === 'cockpit' ? v.feed ? 'feed' : 'agents' : v.kind === 'actors' && v.configOpen ? 'config' : 'main';
    document.querySelector(`tr.selected[data-pane="${pane}"]`)?.scrollIntoView({ block: 'nearest' });
  }
  if (v.input && !previous?.input) document.getElementById('input-editor')?.focus();
  else if (editorFocus && document.getElementById(editorID)) {
    const input = document.getElementById(editorID); input.focus({ preventScroll: true }); input.setSelectionRange(...cursor);
  }
  else if (focusKey) [...document.querySelectorAll('[data-key]')].find(n => n.dataset.key === focusKey)?.focus({ preventScroll: true });
}
document.addEventListener('keydown', event => {
  if (!state || event.metaKey || event.ctrlKey || event.altKey || event.isComposing) return;
  const typing = event.target.closest('textarea,input,[contenteditable]');
  if (typing) {
    if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); submit(); }
    else if (event.key === 'Escape') { event.preventDefault(); key('Escape'); }
    return;
  }
  if (event.target.closest('button,a') && ['Enter', ' '].includes(event.key)) return;
  if (event.target.closest('button,a') && event.key === 'Tab') return;
  if (['text', 'detail'].includes(state.kind) && ['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'].includes(event.key)) {
    const scroller = document.querySelector('.content');
    if (scroller) {
      event.preventDefault();
      scroller.scrollTop = event.key === 'Home' ? 0 : event.key === 'End' ? scroller.scrollHeight : scroller.scrollTop + (['ArrowUp', 'PageUp'].includes(event.key) ? -1 : 1) * (event.key.startsWith('Page') ? scroller.clientHeight * .85 : 36);
    }
    return;
  }
  const keys = ['Enter', 'Escape', 'Tab', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'PageUp', 'PageDown', 'Home', 'End', 'Backspace'];
  const chars = 'jkgGclvxaXynYtToprsdfw?123456789';
  if (state.confirm || keys.includes(event.key) || chars.includes(event.key) && event.key.length === 1) {
    event.preventDefault();
    key(event.key, ['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', 'j', 'k', 'g', 'G'].includes(event.key));
  }
});
async function refresh() {
  if (pending || document.hidden) return;
  if (state && !['cockpit', 'answer', 'report'].includes(state.kind) && state.title !== 'Projects') return;
  try { const view = await json(await fetch('/api/view')); if (!pending) paint(view); }
  catch (error) { fail(error); }
}
refresh();
setInterval(refresh, 1000);
document.addEventListener('visibilitychange', () => { if (!document.hidden) refresh(); });
