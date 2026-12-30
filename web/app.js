'use strict'
const $ = (selector, root = document) => root.querySelector(selector)
const $$ = (selector, root = document) => [...root.querySelectorAll(selector)]
const html = (value) =>
  String(value ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c],
  )
const paths = {
  home: 'M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z',
  tasks: 'M6 3v4m12-4v4M3 10h18M5 5h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V7q0-2 2-2m4 10 2 2 4-4',
  files: 'M8 6 2 12l6 6m8-12 6 6-6 6m-2-15-4 18',
  history: 'M3 11a9 9 0 1 1 2 7M3 4v7h6m3-4v6l4 2',
  variables: 'M9 4H7q-2 0-2 2v4l-3 2 3 2v4q0 2 2 2h2m6-16h2q2 0 2 2v4l3 2-3 2v4q0 2-2 2h-2',
  packages: 'M3 7 12 2l9 5v10l-9 5-9-5zM3 7l9 5 9-5M12 12v10M7.5 4.5l9 5',
  channels: 'M3 10 21 3l-7 18-4-8zm7 3L21 3',
  messages: 'M4 17h16l-2-3V9a6 6 0 0 0-12 0v5zM10 20q2 3 4 0',
  settings:
    'M3 6h4m4 0h10M3 12h11m4 0h3M3 18h3m4 0h11M7 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0m7 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0m-8 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0',
  plus: 'M5 12h14M12 5v14',
  close: 'M6 6l12 12M6 18 18 6',
  menu: 'M3 6h18M3 12h18M3 18h18',
  logout: 'M10 4H4v16h6m5-13 5 5-5 5m-6-5h11',
  theme: 'M21 13a9 9 0 1 1-10-10 7 7 0 0 0 10 10z',
  edit: 'm4 16 13-13 4 4-13 13-5 1zm10-10 4 4',
  delete: 'M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15m-9 4v7m4-7v7',
  run: 'M6 4v16l14-8z',
  stop: 'M5 5h14v14H5z',
  check: 'M4 12l5 5L20 6',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0m-2 5 6 6',
  download: 'M4 15v5h16v-5M12 3v13l-6-6m6 6 6-6',
  upload: 'M4 15v5h16v-5M12 16V3M6 9l6-6 6 6',
  reload: 'M20 8a9 9 0 1 0 1 7M20 3v6h-6',
  folder: 'M3 5h7l2 3h9v12H3z',
  file: 'M5 3h9l5 5v13H5zM14 3v6h5M9 13h6m-6 4h4',
  copy: 'M9 9h12v12H9zM15 6V3H3v12h3',
  failure: 'M12 3a9 9 0 1 0 .1 0M12 7v6m0 3v.1',
  arrow: 'M4 12h16m-6-6 6 6-6 6',
  lock: 'M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3m-4 5v2',
}
const icon = (name) =>
  name ? `<svg class="icon" aria-hidden="true" viewBox="0 0 24 24"><path d="${paths[name]}"/></svg>` : ''
const labels = {
  home: '工作台',
  tasks: '调度管理',
  files: '脚本编辑',
  history: '执行历史',
  variables: '环境变量',
  packages: '语言与依赖',
  channels: '消息通知',
  messages: '消息记录',
  settings: '系统设置',
}
const statuses = {
  running: '运行中',
  success: '成功',
  failure: '失败',
  timeout: '超时',
  stopped: '已停止',
  interrupted: '已中断',
}
const btn = (act, label, id = '', cls = '', glyph = '') =>
  `<button type="button" class="${cls}" data-act="${act}" data-id="${html(id)}">${icon(glyph)}${html(label)}</button>`
const tool = (act, label, id = '', glyph = act, disabled = false) =>
  `<button type="button" class="tool ${act === 'delete' ? 'danger' : ''}" title="${html(label)}" aria-label="${html(label)}" data-act="${act}" data-id="${html(id)}"${disabled ? ' disabled' : ''}>${icon(glyph)}</button>`
const add = (label) => btn('new', label, '', 'primary', 'plus')
const title = (text, sub, actions = '') =>
  `<div class="title"><div><h1>${html(text)}</h1><p>${html(sub)}</p></div><div class="row">${actions}</div></div>`
const panel = (text, body, action = '') =>
  `<section class="panel"><div class="panelTitle"><h2>${html(text)}</h2>${action}</div>${body}</section>`
const empty = (message, action = '') =>
  `<div class="empty">${icon('folder')}<p>${html(message)}</p>${action}</div>`
const badge = (status) =>
  status ? `<span class="badge ${status}">${statuses[status]}</span>` : '<small>尚未运行</small>'
const uid = () => crypto.randomUUID()
let fmt, day
const date = (ts) => (ts ? fmt.format(new Date(ts * 1000)) : '—')
const duration = (ms) => (ms < 1000 ? ms + ' ms' : (ms / 1000).toFixed(2) + ' s')
const options = (values, current) =>
  (Array.isArray(values) ? values.map((v) => [v, v]) : Object.entries(values))
    .map(
      ([val, label]) =>
        `<option value="${html(val)}" ${val === current ? 'selected' : ''}>${html(label)}</option>`,
    )
    .join('')
const field = (label, name, value = '', attrs = '', type = 'text') =>
  `<label>${label}<input name="${name}" type="${type}" value="${html(value)}" ${attrs}></label>`
const num = (label, key, item, min = 0) => field(label, key, item[key], `required min="${min}"`, 'number')
const check = (label, name, current) =>
  `<label class="check"><input type="checkbox" name="${name}" ${current ? 'checked' : ''}>${label}</label>`
const select = (label, key, values, current, attrs = '') =>
  `<label>${label}<select name="${key}" ${attrs}>${options(values, current)}</select></label>`
const many = (label, key, items, current) =>
  items.length
    ? `<fieldset><legend>${label}</legend>${items
        .map((item) => {
          const id = item.id ?? item
          return `<label class="check"><input type="checkbox" name="${key}" value="${html(id)}" ${current.includes(id) ? 'checked' : ''}>${html(item.name ?? item)}</label>`
        })
        .join('')}</fieldset>`
    : ''
const route = () => (Object.hasOwn(labels, location.hash.slice(1)) ? location.hash.slice(1) : 'home')
let page = route(),
  state,
  cfg,
  stream,
  live,
  query = '',
  filter = '',
  offset = 0,
  historyTask = '',
  selection = new Set()
let editor,
  dirty = false,
  fileBrowser,
  packages,
  packageRequest,
  submit,
  formRevision,
  toastTimer,
  renderId = 0
const main = $('main'),
  dialog = $('dialog'),
  form = $('#dialogForm')
function toast(msg, error = false) {
  const node = $('#toast')
  node.textContent = msg
  node.hidden = false
  node.classList.toggle('error', error)
  clearTimeout(toastTimer)
  toastTimer = setTimeout(() => (node.hidden = true), error ? 6000 : 2400)
}
function fail(e) {
  if (dialog.open && $('#error')) {
    $('#error').textContent = e.message
    $('#error').hidden = false
  } else toast(e.message, true)
}
async function api(url, data, method = data === undefined ? 'GET' : 'POST', signal) {
  const headers = { 'X-Sdeck': '1' }
  const body = data instanceof Blob ? data : JSON.stringify(data)
  if (typeof body === 'string') headers['Content-Type'] = 'application/json'
  const res = await fetch('/api/' + url, { method, headers, body, signal })
  if (res.status === 401) {
    login()
    throw new Error('请使用 OAuth 2.0 登录')
  }
  if (!res.ok) {
    const msg = await res.text()
    let error
    try {
      error = JSON.parse(msg).error
    } catch {}
    throw new Error(error || msg || '请求失败')
  }
  return res.status === 204 ? null : res.json()
}
function login() {
  stream?.close()
  live?.close()
  $('#pathPicker').close()
  dialog.close()
  $('#shell').hidden = true
  $('#loading').hidden = true
  $('#login').hidden = false
  $('#denied').hidden = !location.search.includes('denied')
}
function modal(label, content, save, action = '保存') {
  formRevision = state.revision
  submit = save
  form.innerHTML = `<div class="panelTitle"><h2 id="dialogTitle">${html(label)}</h2>${tool('close', '关闭')}</div><div class="body">${content}<p id="error" class="danger" role="alert" hidden></p></div>${save ? `<footer>${btn('close', '取消')}<button class="primary" type="submit">${action}</button></footer>` : ''}`
  if (!dialog.open) dialog.showModal()
}
form.onsubmit = async (e) => {
  e.preventDefault()
  if (!submit) return
  const button = $('[type=submit]', form)
  button.disabled = true
  const data = new FormData(form)
  try {
    await submit(Object.fromEntries(data), data)
    if (button.isConnected) dialog.close()
  } catch (err) {
    if (button.isConnected) fail(err)
    else toast(err.message, true)
  } finally {
    button.disabled = false
  }
}
dialog.onclose = () => {
  live?.close()
  form.replaceChildren()
  submit = null
}
function table(head, rows, none = '没有匹配的记录') {
  return rows.length
    ? `<div class="scroll"><table><thead><tr>${head.map((h) => `<th>${h}</th>`).join('')}</tr></thead><tbody>${rows.map((row) => `<tr>${row.map((cell, i) => `<td data-label="${html(head[i].startsWith('<') ? '' : head[i])}">${cell}</td>`).join('')}</tr>`).join('')}</tbody></table></div>`
    : empty(none)
}
const tools = (id) => `<div class="row">${tool('edit', '编辑', id)}${tool('delete', '删除', id)}</div>`
const matches = (...fields) => !query || fields.join(' ').toLowerCase().includes(query.trim().toLowerCase())
function toolbar(extra = '', placeholder = '搜索名称…') {
  return `<div class="toolbar"><label class="search">${icon('search')}<input id="search" aria-label="搜索" type="search" placeholder="${placeholder}" value="${html(query)}"></label>${extra}</div>`
}
function pages(total, more = total > (offset + 1) * cfg.page_size) {
  if (!offset && !more) return ''
  return `<div class="pages">${offset ? btn('prev', '上一页') : ''} 第 ${offset + 1} 页 ${total != null ? ' · 共 ' + total + ' 条' : ''} ${more ? btn('next', '下一页') : ''}</div>`
}
const slice = (rows) => rows.slice(offset * cfg.page_size, (offset + 1) * cfg.page_size)
const statusFilter = (values) =>
  `<select id="filter" aria-label="状态筛选">${options({ '': '全部状态', ...values }, filter)}</select>`
const cronText = (t) => (!t.cron ? '仅手动' : t.cron === '@startup' ? '启动时' : t.cron)
function fileKind(path) {
  if (!path) return 'CMD'
  if (/\.py$/i.test(path)) return 'Py'
  if (/\.(js|cjs|mjs)$/i.test(path)) return 'JS'
  if (/\.(sh|bash)$/i.test(path)) return 'SH'
  if (/\.jar$/i.test(path)) return 'JAR'
  return 'BIN'
}
function fileLabel(path) {
  const kind = fileKind(path)
  return `<span class="fileLabel ${kind.toLowerCase()}">${kind}</span>`
}
function defaultCommand(path) {
  if (!path) return ''
  const interpreter = { Py: 'python3 -u -B ', JS: 'node ', SH: 'bash ', JAR: 'java -jar ', BIN: '' }[
    fileKind(path)
  ]
  return interpreter + '"$SDECK_FILE" "$@"'
}
function fileSize(n) {
  if (n < 1024) return n + ' B'
  if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KiB'
  return (n / 1024 / 1024).toFixed(1) + ' MiB'
}
function chart() {
  const max = Math.max(1, ...state.trend.map(([n]) => n))
  const bars = state.trend
    .map(([n, k], i) => {
      const height = (128 * n) / max
      return `<g><title>${24 - i} 至 ${23 - i} 小时前 · ${n} 次运行，成功 ${k} 次</title><rect x="${i * 24 + 4}" y="${144 - height}" rx="3" width="15" height="${Math.max(2, height)}" class="total"/><rect x="${i * 24 + 4}" y="${144 - (128 * k) / max}" rx="3" width="15" height="${(128 * k) / max}" class="ok"/></g>`
    })
    .join('')
  return `<div class="chart"><svg viewBox="0 0 576 150" preserveAspectRatio="none" role="img" aria-label="最近 24 小时共运行 ${state.stats.total} 次"><path d="M0 16h576M0 48h576M0 80h576M0 112h576M0 144h576"/>${bars}</svg><div class="axis"><span>24 小时前</span><span>18h</span><span>12h</span><span>6h</span><span>现在</span></div></div>`
}
function historyRows(rows) {
  return table(
    ['任务名称', '触发方式', '执行时间', '耗时', '状态', '操作'],
    rows.map((r) => [
      btn('output', r.name, r.id, 'link'),
      html(r.source),
      date(r.started),
      r.status === 'running' ? '—' : duration(r.duration),
      badge(r.status),
      `<div class="row">${tool('output', '查看日志', r.id, 'file')}${r.status === 'running' ? tool('stop', '停止', r.id) : cfg.tasks.some((t) => t.id === r.task) ? tool('run', '再次执行', r.task) : ''}</div>`,
    ]),
    '还没有执行记录',
  )
}
function home(rows) {
  const { stats, next, running } = state
  const upcoming = cfg.tasks
    .filter((t) => next[t.id])
    .sort((a, b) => next[a.id] - next[b.id])
    .slice(0, 4)
  const kpis = [
    ['tasks', '脚本任务', cfg.tasks.length, '启用 ' + cfg.tasks.filter((t) => t.enabled).length, 'tasks'],
    ['run', '正在运行', running.length, '当前', 'history'],
    ['check', '执行成功', stats.success, '近 24 小时', 'history'],
    ['failure', '执行异常', stats.failed, '近 24 小时', 'history'],
  ]
  const cards = kpis
    .map(
      ([i, label, n, sub, target]) =>
        `<a class="panel kpi ${i}" href="#${target}"><div class="tile">${icon(i)}</div><div><span>${label}</span><div><strong>${n}</strong> <small>${sub}</small></div></div></a>`,
    )
    .join('')
  const queue = upcoming
    .map(
      (t) =>
        `<button class="upcoming" data-act="task" data-id="${t.id}">${fileLabel(t.path)}<b>${html(t.name)}</b><small>${date(next[t.id])}</small></button>`,
    )
    .join('')
  return (
    title('工作台', `${day.format(new Date())}  ·  调度时区 UTC${state.zone}`, add('新建脚本任务')) +
    `<div class="metrics">${cards}</div><div class="grid">${panel('运行趋势', chart(), `<small class="legend">成功 <span>其他</span> · 共 ${stats.total} 次</small>`)}
    ${panel('即将执行', queue ? `<div class="queue">${queue}</div>` : empty('暂无定时计划'), '<a href="#tasks">全部任务 →</a>')}</div>` +
    panel('最近执行', historyRows(rows.slice(0, 6)), '<a href="#history">全部记录 →</a>')
  )
}
function tasks() {
  const list = cfg.tasks
    .filter(
      (t) =>
        matches(t.name, t.path, t.note) &&
        (!filter ||
          (filter === 'running'
            ? state.running.some((r) => r.task === t.id)
            : t.enabled === (filter === 'enabled'))),
    )
    .sort((a, b) => Number(b.pinned) - Number(a.pinned))
  const batch = selection.size
    ? `<div class="row"><small>已选 ${selection.size}</small>${btn('enable', '启用') + btn('disable', '停用') + btn('removeMany', '删除', '', 'danger')}</div>`
    : ''
  const data = slice(list).map((t) => {
    const last = state.last[t.id],
      busy = state.running.find((r) => r.task === t.id),
      latestLog = tool('output', last ? '最新日志' : '最新日志（暂无执行记录）', last?.id, 'file', !last)
    return [
      `<input class="pick" type="checkbox" aria-label="选择 ${html(t.name)}" data-key="${t.id}" ${selection.has(t.id) ? 'checked' : ''}>`,
      `<div class="row name">${fileLabel(t.path)}<div>${btn('task', t.name, t.id, 'link')}<small>${html(t.path || '自定义命令')}${t.note ? ' · ' + html(t.note) : ''}</small></div></div>`,
      `<code>${html(cronText(t))}</code><small>${date(state.next[t.id])}</small>`,
      `${badge(busy ? 'running' : last?.status)}<small>${date(last?.started)}</small>`,
      `<button role="switch" aria-label="启用 ${html(t.name)}" aria-checked="${t.enabled}" data-act="toggle" data-id="${t.id}"></button>`,
      `<div class="row">${busy ? tool('stop', '停止', busy.id) : tool('run', '立即执行', t.id)}${latestLog}${tool('logs', '执行历史', t.id, 'history')}${tool('task', '编辑', t.id, 'edit')}${tool('delete', '删除', t.id)}</div>`,
    ]
  })
  return (
    title('调度管理', `共 ${cfg.tasks.length} 个脚本任务 · UTC${state.zone}`, add('新建脚本任务')) +
    (state.landlock
      ? ''
      : '<p class="danger" role="alert">无法使用 Landlock ABI 3，已阻止任务运行。请检查宿主机内核与容器安全策略。</p>') +
    `<section class="panel">${toolbar(statusFilter({ enabled: '已启用', disabled: '已停用', running: '运行中' }) + batch, '搜索任务、脚本或备注…')}
    ${table(['<input type="checkbox" id="pickAll" aria-label="选择本页">', '任务 / 脚本', '计划 / 下次执行', '最近执行', '启用', '操作'], data, '暂无任务，点击「新建脚本任务」开始') + pages(list.length)}</section>`
  )
}
function variableTags() {
  return [...new Set(cfg.variables.flatMap((v) => v.tags))].sort((a, b) => a.localeCompare(b, 'zh-CN'))
}
function variableLabels() {
  const names = new Map()
  for (const [name, rows] of Map.groupBy(cfg.variables, (v) => v.name)) {
    rows.forEach((v, i) => names.set(v, rows.length > 1 ? `${name} #${i + 1}` : name))
  }
  return names
}
function tagSelect(id, current = '', tags = variableTags()) {
  return `<select id="${id}" aria-label="按标签筛选"><option value="">全部标签</option>${options(tags, current)}</select>`
}
function variableFilter(search, tag) {
  const text = search.trim().toLowerCase()
  return (v) =>
    (!tag || v.tags.includes(tag)) &&
    (!text ||
      (v.name + ' ' + v.note).toLowerCase().includes(text) ||
      v.tags.some((t) => t.toLowerCase().startsWith(text)))
}
const showTags = (tags) => tags.map((tag) => `<span class="chip">${html(tag)}</span>`).join('')
const parseTags = (value) => [
  ...new Set(
    value
      .split(/[,，\n]/)
      .map((s) => s.trim())
      .filter(Boolean),
  ),
]
function editTags() {
  const tags = variableTags()
  modal(
    '管理变量标签',
    `<small>修改名称会同步更新所有带该标签的变量。清空名称可移除标签，已授权的变量不变。</small>${tags.map((tag, i) => field(html(tag) + ' · ' + cfg.variables.filter((v) => v.tags.includes(tag)).length + ' 个变量', 'label' + i, tag)).join('')}`,
    async (data) => {
      const changes = new Map(tags.map((tag, i) => [tag, data['label' + i].trim()]))
      const next = structuredClone(cfg)
      for (const v of next.variables) v.tags = [...new Set(v.tags.map((t) => changes.get(t)).filter(Boolean))]
      filter = ''
      return persist(next, formRevision)
    },
  )
}
function resources() {
  const env = page === 'variables'
  const names = env && variableLabels()
  const label = env ? '变量' : '通知渠道'
  const tags = env ? variableTags() : []
  const tagged = tags.length > 0
  if (env && !tags.includes(filter)) filter = ''
  const list = cfg[page].filter(env ? variableFilter(query, filter) : (v) => matches(v.name, v.note))
  const head = env ? ['变量名称', '标签', '状态', '操作'] : ['渠道名称', '服务', '触发条件', '状态', '操作']
  const rows = slice(list).map((v) => {
    const key = keyOf(v),
      enabled = v.enabled ? '<span class="badge success">已启用</span>' : '<small>已停用</small>'
    return env
      ? [
          `<b>${html(names.get(v))}</b><small>${html(v.note)}</small>`,
          showTags(v.tags) || '<small>—</small>',
          enabled,
          tools(key),
        ]
      : [
          html(v.name),
          html(types[v.kind]),
          triggers[v.trigger] + (v.tasks.length ? ` · ${v.tasks.length} 个任务` : ' · 全部任务'),
          enabled,
          `<div class="row">${tool('test', '测试发送', key, 'channels')}${tools(key)}</div>`,
        ]
  })
  return (
    title(
      labels[page],
      env
        ? '变量值加密保存。同名变量按列表顺序用 & 连接，仅包含任务已选且启用的项。'
        : '按执行结果和日志内容推送消息。',
      (tagged ? btn('editTags', '管理标签') : '') + add('新建' + label),
    ) +
    `<section class="panel">${toolbar(tagged ? tagSelect('filter', filter, tags) : '', env ? '搜索名称、备注或标签前缀…' : '搜索渠道名称…') + table(head, rows, '暂无' + label) + pages(list.length)}</section>`
  )
}
function records(data) {
  const logs = page === 'history'
  const extra = logs
    ? statusFilter(statuses) +
      select(
        '',
        'historyTask',
        { '': '全部任务', ...Object.fromEntries(cfg.tasks.map((t) => [t.id, t.name])) },
        historyTask,
        'aria-label="按任务筛选"',
      )
    : ''
  const rows = logs
    ? historyRows(data.rows)
    : table(
        ['类别', '内容', '时间'],
        data.rows.map((m) => [
          `<span class="badge">${html(m.kind)}</span>`,
          `${m.seen ? '' : '<span class="dot"></span>'}${html(m.body)}`,
          date(m.created),
        ]),
        '暂无消息',
      )
  return (
    title(
      labels[page],
      logs
        ? '执行记录与输出默认保存在 tmpfs，超过 24 MiB 时清理旧记录，容器重启后清空。'
        : '登录、调度、依赖安装和通知记录。',
      (logs ? '' : btn('read', '全部已读')) + btn('clear', '清空记录', '', 'danger', 'delete'),
    ) +
    `<section class="panel">${toolbar(extra, logs ? '搜索任务名称…' : '搜索消息…') + rows + pages(null, data.more)}</section>`
  )
}
function installStatus() {
  const { queue, stage, started, system, last } = state.installs
  const row = (job, status, label, detail, error = '') => {
    const action = { install: '安装', reinstall: '重装', remove: '卸载' }[job.action]
    const title = job.runtime ? `${job.runtime === 'node' ? 'npm' : 'pip'} ${action}` : '启动安装'
    return `<div class="installRow"><div class="row"><span class="badge ${status}">${label}</span><strong>${title}</strong>
      <span>${html(job.packages.join(', '))}</span><small>${html(detail)}</small></div>
      ${error ? `<pre class="danger" tabindex="0">${html(error)}</pre>` : ''}</div>`
  }
  const rows = queue.map((job, index) =>
    index
      ? row(job, '', '排队中', `前面还有 ${index} 项`)
      : row(job, 'running', '处理中', `${stage} · ${date(started)} 开始`),
  )
  for (const result of [last, system].filter(Boolean).sort((a, b) => b.time - a.time)) {
    const { job, error, time, stage } = result
    if (!job.runtime && queue.some((item) => !item.runtime)) continue
    if (!job.runtime && !cfg.system_packages.length && !cfg.install_script.trim()) continue
    rows.push(row(job, error ? 'failure' : 'success', error ? '失败' : '已完成', `${error ? stage + ' · ' : ''}${date(time)}`, error))
  }
  return rows.length ? panel('安装状态', `<div role="status">${rows.join('')}</div>`) : ''
}
function deps() {
  const heading = title(
    '语言与依赖',
    '管理系统库和脚本依赖。',
    btn('proxy', state.install_proxy ? '下载代理 · 已启用' : '下载代理') +
      btn('libraries', '启动安装', '', '', 'packages') + add('安装依赖'),
  ) + installStatus()
  if (!packages) return heading + '<p role="status">正在读取依赖清单…</p>'
  if (packages.error) return heading + `<div class="panel body"><p class="danger" role="alert">${html(packages.error)}</p>${btn('reloadPackages', '重新读取')}</div>`
  const { queue, stage, system } = state.installs
  const libraries = cfg.system_packages.map((name) => {
    const position = queue.findIndex((job) => !job.runtime && job.packages.includes(name))
    let status = 'success', label = '已安装'
    if (packages.missing.includes(name) && !(position === 0 && stage === '执行安装脚本')) {
      if (position >= 0) {
        status = 'running'
        label = position ? '排队中' : '安装中'
      } else {
        status = 'failure'
        label = system?.error && system.job.packages.includes(name) ? '安装失败' : '未安装'
      }
    }
    return `<code class="badge ${status}">${html(name)} · ${label}</code>`
  })
  if (state.install_script_status) {
    const [status, label] = {
      unconfirmed: ['failure', '待确认'],
      idle: ['', '未执行'],
      queued: ['running', '排队中'],
      waiting: ['running', '等待系统库'],
      running: ['running', '执行中'],
      success: ['success', '执行成功'],
      failure: ['failure', '执行失败'],
    }[state.install_script_status]
    libraries.push(`<span class="badge ${status}">Bash 安装脚本 · ${label}</span>`)
  }
  const list = packages.items.filter((v) => matches(v.name) && (!filter || v.runtime === filter))
  const rows = slice(list).map((v) => {
    const key = packages.items.indexOf(v)
    return [
      html(v.name),
      v.runtime === 'node' ? 'Node.js' : 'Python',
      html(v.version),
      `<div class="row">${btn('reinstall', '重装', key)}${btn('uninstall', '卸载', key, 'danger')}</div>`,
    ]
  })
  return (
    heading +
    `<div class="grid runtimes"><div class="panel row">${fileLabel('x.js')}Node.js ${html(packages.node)} <small>npm</small></div><div class="panel row">${fileLabel('x.py')}${html(packages.python)} <small>pip</small></div></div>
    ${libraries.length ? panel('启动安装', `<div class="row libraries">${libraries.join('')}</div>`) : ''}
    <section class="panel">${toolbar(`<select aria-label="运行环境"  id="filter">${options({ '': '全部语言', node: 'Node.js', python: 'Python' }, filter)}</select>`) + table(['依赖', '环境', '版本', '操作'], rows, '暂无依赖') + pages(list.length)}</section>`
  )
}
function settings() {
  const commands = cfg.system_commands.map((item) => `<code class="badge">${html(item)}</code>`).join('')
  return (
    title('系统设置', '管理任务权限、会话、数据保留与备份。') +
    panel('系统命令权限', `<div class="row libraries">${commands || '<small>仅保留任务和运行环境的基础权限</small>'}</div>`, btn('systemCommands', '编辑')) +
    `<div class="grid settings">
  ${panel('OAuth 2.0 身份登录', `<dl><dt>身份源</dt><dd>${html(state.provider)}</dd><dt>身份 ID</dt><dd>${html(state.user)}</dd><dt>回调地址</dt><dd><code>${html(state.callback)}</code></dd><dt>会话有效期</dt><dd>${cfg.session_hours} 小时</dd></dl>`)}
  ${panel('数据与会话', `<dl><dt>每页显示</dt><dd>${cfg.page_size} 条</dd><dt>执行记录上限</dt><dd>${cfg.history_limit} 条</dd><dt>消息记录上限</dt><dd>${cfg.message_limit} 条</dd></dl>`, btn('prefs', '编辑'))}
  ${panel('备份与恢复', `<div class="body"><p>备份包含脚本、任务、变量、启动安装和通知配置。变量值、代理和通知地址需原数据密钥才能恢复。执行历史和依赖目录不包含在内。</p><div class="row"><a class="btn primary" href="/api/backup">下载备份</a>${btn('restore', '恢复备份')}</div></div>`)}
  ${panel('关于 SDeck', `<div class="body"><p>基于 <a href="https://github.com/engigu/baihu-panel">Baihu Panel 白虎面板</a> 重构</p><small>Copyright 2025 engigu · Apache License 2.0</small><a href="https://github.com/dream10201/sdeck">查看项目 →</a></div>`)}
  </div>`
  )
}
function filePage() {
  return (
    title(
      '脚本编辑',
      '上传任意文件 · 单文件最多 1 GiB',
      btn('mkdir', '新建目录', '', '', 'folder') +
        btn('extract', '解压 ZIP') +
        btn('upload', '上传', '', '', 'upload') +
        add('新建文件'),
    ) +
    `<p id="transfer" role="status" hidden></p><section class="panel editor"><div class="browser"><div class="directory" id="tree"></div><a href="/api/backup?scripts=true">下载脚本 ZIP</a></div><div id="codePane">${editorEmpty()}</div></section>`
  )
}
const joinPath = (dir, name) => (dir ? `${dir}/${name}` : name)
const parentPath = (path) => path.slice(0, Math.max(0, path.lastIndexOf('/')))
const editingPath = (path) => editor && (editor.path === path || editor.path.startsWith(path + '/'))
const editorEmpty = () => empty('选择文件开始编辑', add('新建文件'))

function directoryBrowser(host, { initial = '', pick, grants } = {}) {
  const editing = !pick && !grants
  host.innerHTML = `<div class="dirTop"><div class="row"><div class="crumbs" aria-label="目录路径"></div>${tool('reloadDir', '刷新目录', '', 'reload')}</div>
    <label class="search">${icon('search')}<input aria-label="搜索当前目录" type="search" placeholder="搜索当前目录…"></label></div>
    <div class="entries" aria-live="polite"></div><div class="pager"></div>`
  const search = $('input', host),
    list = $('.entries', host),
    pager = $('.pager', host),
    crumbs = $('.crumbs', host)
  let dir = initial,
    index = 0,
    timer,
    controller
  async function load(path = dir, requested = index) {
    clearTimeout(timer)
    controller?.abort()
    controller = new AbortController()
    const { signal } = controller
    if (dir !== path) search.value = ''
    dir = path
    index = requested
    let part = ''
    crumbs.innerHTML =
      btn('dir', '根目录', '', 'link') +
      (dir
        ? dir
            .split('/')
            .map((name) => {
              part = joinPath(part, name)
              return ' / ' + btn('dir', name, part, 'link')
            })
            .join('')
        : '')
    crumbs.lastElementChild.setAttribute('aria-current', 'location')
    crumbs.scrollLeft = crumbs.scrollWidth
    const params = new URLSearchParams({ path: dir, q: search.value, page: index, dirs: !!grants })
    list.setAttribute('aria-busy', 'true')
    list.innerHTML = '<p>加载中…</p>'
    pager.replaceChildren()
    try {
      const data = await api('files?' + params, undefined, 'GET', signal)
      if (signal.aborted || !host.isConnected) return
      index = data.page
      list.innerHTML =
        data.items
          .map((entry) => {
            const folder = entry.endsWith('/'),
              name = folder ? entry.slice(0, -1) : entry
            const full = joinPath(dir, name)
            const action = folder ? 'dir' : editing ? 'open' : 'pickFile'
            let controls = ''
            if (editing)
              controls = tool('rename', '重命名或移动', full, 'edit') + tool('delete', '删除', joinPath(dir, entry))
            else if (grants)
              controls = `<input type="checkbox" aria-label="授权目录 ${html(full)}" value="${html(full)}" ${grants.has(full) ? 'checked' : ''}>`
            return `<div class="node">${btn(action, name, full, 'link', folder ? 'folder' : 'file')}${controls}</div>`
          })
          .join('') || `<p>${search.value ? '没有匹配项' : grants ? '没有子目录' : '目录为空'}</p>`
      list.scrollTop = 0
      if (editing) markSelected()
      pager.innerHTML = `${index ? btn('dirPrev', '上一页') : ''}<small>${index + 1} / ${data.pages} · ${data.total} 项</small>${index + 1 < data.pages ? btn('dirNext', '下一页') : ''}`
    } catch (e) {
      if (!signal.aborted) list.textContent = e.message
    } finally {
      if (!signal.aborted) list.removeAttribute('aria-busy')
    }
  }
  search.oninput = () => {
    clearTimeout(timer)
    controller?.abort()
    timer = setTimeout(() => load(dir, 0), 160)
  }
  host.onclick = (e) => {
    const button = e.target.closest('[data-act]')
    if (!button) return
    const { act, id } = button.dataset
    if (act === 'dir') load(id, 0)
    else if (act === 'reloadDir') load()
    else if (act === 'dirNext' || act === 'dirPrev') load(dir, index + (act === 'dirNext' ? 1 : -1))
    else if (act === 'pickFile') pick(id)
    else return
    e.stopPropagation()
  }
  if (grants)
    list.onchange = (e) => {
      const box = e.target
      if (box.checked) grants.add(box.value)
      else grants.delete(box.value)
      $('#grantCount').textContent = grants.size
    }
  load()
  return {
    get path() {
      return dir
    },
    load,
    close() {
      clearTimeout(timer)
      controller?.abort()
    },
  }
}

function markSelected() {
  for (const row of $$('#tree .node'))
    row.classList.toggle('selected', $('[data-act=open]', row)?.dataset.id === editor?.path && !!editor)
}

function pathField(label, key, value = '') {
  return `<div class="pathField">${field(label, key, value, 'placeholder="相对路径，可留空" autocomplete="off"')}${btn('browse', '浏览', key, '', 'folder')}</div>`
}
function readDirs(dirs) {
  return many('已授权的只读目录', 'read_dirs', dirs, dirs)
}
function browse(key) {
  const dirs = key === 'read_dirs'
  const input = form.elements[key]
  const grants = dirs ? new Set(new FormData(form).getAll('read_dirs')) : null
  const picker = $('#pathPicker')
  picker.innerHTML = `<div class="panelTitle"><h2 id="pickerTitle">${dirs ? '选择只读目录' : '选择任务文件'}</h2><button type="button" class="tool" aria-label="关闭">${icon('close')}</button></div>
    <div class="directory"></div>
    ${dirs ? `<footer><small>已选 <span id="grantCount">${grants.size}</span> 个目录</small><button type="button" class="primary">确定</button></footer>` : ''}`
  picker.showModal()
  const browser = directoryBrowser($('.directory', picker), {
    initial: dirs ? '' : parentPath(input.value),
    grants,
    pick(path) {
      input.value = path
      input.dispatchEvent(new Event('input'))
      picker.close()
    },
  })
  $('button', picker).onclick = () => picker.close()
  if (dirs)
    $('footer button', picker).onclick = () => {
      $('#readDirs').innerHTML = readDirs([...grants])
      picker.close()
    }
  picker.onclose = () => {
    browser.close()
    picker.replaceChildren()
  }
  $('input[type=search]', picker).focus()
}

const tokens = {
  shell:
    /(#.*)|("(?:\\.|[^"\\\n])*"|'[^'\n]*')|(\b(?:if|then|else|fi|elif|case|esac|while|for|do|done|in|function|return|exit|local|export|set)\b)|(\$[\w@?#]+|\b\d+\b)|(\b(?:echo|printf|read|cd|test|exec|source)\b)/g,
  python:
    /(#.*)|("""[\s\S]*?(?:"""|$)|'''[\s\S]*?(?:'''|$)|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')|(\b(?:and|as|assert|async|await|break|class|continue|def|del|elif|else|except|finally|for|from|global|if|import|in|is|lambda|match|case|nonlocal|not|or|pass|raise|return|try|while|with|yield)\b)|(\b(?:True|False|None|\d+(?:\.\d+)?)\b)|(\b[a-zA-Z_]\w*(?=\s*\())/g,
  node: /(\/\/.*|\/\*[\s\S]*?(?:\*\/|$))|("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\[\s\S]|[^`\\])*`)|(\b(?:as|async|await|break|case|catch|class|const|continue|default|delete|do|else|export|extends|finally|for|from|function|if|import|in|instanceof|let|new|of|return|static|switch|this|throw|try|typeof|var|while|yield)\b)|(\b(?:true|false|null|undefined|\d+(?:\.\d+)?)\b)|(\b[a-zA-Z_]\w*(?=\s*\())/g,
}
function highlight(text, pattern) {
  let result = '',
    start = 0
  for (const m of text.matchAll(pattern)) {
    const kind = m[1] ? 'comment' : m[2] ? 'string' : m[3] ? 'keyword' : m[4] ? 'literal' : 'function'
    result += html(text.slice(start, m.index)) + `<span class="syntax-${kind}">${html(m[0])}</span>`
    start = m.index + m[0].length
  }
  return result + html(text.slice(start)) + '\n'
}
function showFile() {
  const { path, text } = editor
  const download = `<a class="btn" href="/api/download?${new URLSearchParams({ path })}" download>${icon('download')}下载</a>`
  const header = `<div class="tools"><b>${html(path)}</b><small id="dirty"></small><span class="spacer"></span>${download}${btn('schedule', '新建脚本任务', path)}</div>`
  if (text === null) {
    dirty = false
    $('#codePane').innerHTML =
      header +
      `<div class="empty">${icon('file')}<h2>${fileSize(editor.size)}</h2><p>${editor.large ? '超过 4 MiB，无法在线编辑' : '二进制文件，无法在线编辑'}</p></div>`
    markSelected()
    return
  }
  $('#codePane').innerHTML =
    header +
    `<div class="code"><pre id="lines" aria-hidden="true"></pre><div class="source"><pre id="highlight" aria-hidden="true"></pre><textarea id="source" autocapitalize="off" spellcheck="false" wrap="off" aria-label="编辑脚本"></textarea></div></div><div class="foot"><small id="pos"></small><small>UTF-8 · Ctrl / ⌘ + S</small>${btn('saveFile', '保存', '', 'primary')}</div>`
  const input = $('#source'),
    numbers = $('#lines'),
    code = $('#highlight')
  input.value = text
  const lineHeight = parseFloat(getComputedStyle(input).lineHeight)
  let lines = [],
    firstLine = -1,
    frame
  const position = () => {
    const before = input.value.slice(0, input.selectionStart)
    $('#pos').textContent = `行 ${before.split('\n').length} · 列 ${before.length - before.lastIndexOf('\n')}`
  }
  const paint = () => {
    if (!input.isConnected) return
    numbers.scrollTop = input.scrollTop
    const block = Math.max(100, Math.ceil(input.clientHeight / lineHeight))
    const start = Math.max(0, Math.floor(input.scrollTop / lineHeight / block) - 1) * block
    code.style.transform = `translate(${-input.scrollLeft}px, ${start * lineHeight - input.scrollTop}px)`
    if (firstLine === start) return
    firstLine = start
    const pattern = { Py: tokens.python, JS: tokens.node, SH: tokens.shell }[fileKind(editor.path)]
    input.classList.toggle('colored', !!pattern)
    code.innerHTML = pattern ? highlight(lines.slice(start, start + block * 3).join('\n'), pattern) : ''
  }
  const update = () => {
    const previous = lines.length
    lines = input.value.split('\n')
    firstLine = -1
    if (previous !== lines.length) {
      numbers.textContent = lines.map((_, i) => i + 1).join('\n')
    }
    dirty = input.value !== editor.text
    $('#dirty').textContent = dirty ? '未保存' : ''
    position()
    cancelAnimationFrame(frame)
    frame = requestAnimationFrame(paint)
  }
  input.oninput = update
  input.onkeyup = input.onclick = position
  input.onscroll = paint
  input.onkeydown = (e) => {
    if (e.key === 'Tab' && !e.shiftKey && !e.ctrlKey) {
      e.preventDefault()
      input.setRangeText('    ', input.selectionStart, input.selectionEnd, 'end')
      update()
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
      e.preventDefault()
      saveFile().catch(fail)
    }
  }
  update()
  markSelected()
}
async function saveFile() {
  const file = editor,
    text = $('#source').value
  const res = await api('files', { op: 'save', path: file.path, text, hash: file.hash })
  if (editor === file) {
    Object.assign(file, { hash: res.hash, text })
    $('#source').oninput()
    toast('文件已保存')
  }
}
function discard() {
  return !dirty || confirm('当前文件尚未保存，确定放弃修改？')
}
async function openFile(path) {
  if (!discard()) return
  const data = await api('file?' + new URLSearchParams({ path }))
  if (page !== 'files') return
  editor = { path, ...data }
  showFile()
}
const types = {
  webhook: 'Webhook',
  wecom: '企业微信',
}
const triggers = { failure: '执行异常', success: '执行成功', all: '每次执行' }
function keyOf(v) {
  return v.id ?? v.name
}
async function persist(config, revision = state.revision) {
  await api('config', { config, revision })
  selection.clear()
  await refresh(true)
  toast('已保存')
}
function setItem(section, key, item) {
  const next = structuredClone(cfg),
    list = next[section]
  const index = list.findIndex((v) => keyOf(v) === key)
  if (index < 0) list.push(item)
  else list[index] = item
  return persist(next, formRevision)
}
function variablePicker(selected) {
  if (!cfg.variables.length) return '<small>暂无环境变量。任务默认不注入任何面板变量。</small>'
  const names = variableLabels()
  return `<div class="vars">
    <div class="row"><input type="search" id="varSearch" aria-label="搜索变量" placeholder="搜索名称、备注或标签前缀…">${tagSelect('varTag')}</div>
    <div class="row"><button type="button" id="pickVars">全选筛选结果</button><button type="button" id="clearVars">取消筛选结果</button><small id="varStats" aria-live="polite"></small></div>
    <div class="varList">${cfg.variables.map((v) => `<label><input type="checkbox" name="vars" value="${html(keyOf(v))}" ${selected.includes(keyOf(v)) ? 'checked' : ''}><span><b>${html(names.get(v))}</b>${v.enabled ? '' : ' · 已停用'}<small>${html(v.note)}</small></span><span>${showTags(v.tags)}</span></label>`).join('')}<p hidden>没有匹配的变量</p></div>
    <small>只注入勾选且启用的项。同名值按列表顺序用 &amp; 连接，新增同名或同标签项不会自动授权。</small></div>`
}
function bindVariables() {
  const search = $('#varSearch')
  if (!search) return
  const tag = $('#varTag'),
    boxes = $$('input[name=vars]', form),
    vars = cfg.variables
  function update(select) {
    const matchesVariable = variableFilter(search.value, tag.value)
    let visible = 0,
      checked = 0,
      eligible = 0,
      removable = 0
    boxes.forEach((box, i) => {
      const v = vars[i]
      const match = matchesVariable(v)
      box.parentElement.hidden = !match
      if (match) {
        visible++
        if (select === false || (select === true && v.enabled)) box.checked = select
        if (box.checked) removable++
        else if (v.enabled) eligible++
      }
      if (box.checked) checked++
    })
    $('#varStats').textContent = `匹配 ${visible} · 已选 ${checked}`
    $('#varCount').textContent = checked
    $('#pickVars').disabled = !eligible
    $('#clearVars').disabled = !removable
    $('.varList p').hidden = !!visible
  }
  search.oninput = tag.onchange = $('.varList').onchange = () => update()
  $('#pickVars').onclick = () => update(true)
  $('#clearVars').onclick = () => update(false)
  update()
}
function taskModal(key, path = '') {
  const t = cfg.tasks.find((t) => t.id === key) || {
    id: uid(),
    name: '',
    path,
    command: '',
    enabled: true,
    vars: [],
    read_dirs: [],
    args: [],
    cron: '0 9 * * *',
    interval: 30,
    timeout: 600,
    retries: 0,
    jitter: 0,
    keep: 0,
  }
  const mode = t.cron === '' ? 'manual' : t.cron === '@startup' ? 'startup' : 'cron'
  const presets = {
    '': '常用计划',
    '*/5 * * * *': '每 5 分钟',
    '0 * * * *': '每小时',
    '0 9 * * *': '每天 09:00',
    '0 9 * * 1-5': '工作日 09:00',
    '0 0 1 * *': '每月 1 日',
  }
  modal(
    key ? '编辑脚本任务' : '新建脚本任务',
    `
    ${field('任务名称', 'name', t.name, 'required maxlength="128" autofocus')}
    ${pathField('任务文件 · 留空仅运行命令', 'path', t.path)}
    <small id="directoryHint" aria-live="polite"></small>
    <div class="command"><div class="row"><label for="command">运行命令</label><span class="spacer"></span><button id="resetCommand" class="link" type="button">恢复自动命令</button></div>
    <textarea id="command" name="command" rows="2" spellcheck="false" autocapitalize="off" placeholder="输入 Bash 命令或选择任务文件">${html(t.command || defaultCommand(t.path))}</textarea>
    <small>自定义命令使用 Bash。<code>"$SDECK_FILE"</code> 引用所选文件，<code>"$@"</code> 引用任务参数。</small>
    <small id="javaHint" hidden>运行 JAR 需要 Java，可在启动安装中添加 default-jre-headless。</small></div>
    <div class="pair">${select('触发方式', 'mode', { cron: 'Cron 定时', manual: '仅手动', startup: '服务启动时' }, mode)}${num('超时秒数 · 0 不限制', 'timeout', t)}</div>
    <div class="pair" id="plan">${field('Cron · 5 或 6 段', 'cron', mode === 'cron' ? t.cron : '0 9 * * *') + select('快捷填入', 'preset', presets, '')}</div>
    ${field('备注', 'note', t.note)}
    <div class="row">${check('启用', 'enabled', t.enabled) + check('置顶', 'pinned', t.pinned) + check('允许并行', 'parallel', t.parallel)}</div>
    <details><summary>环境变量 · 已选 <span id="varCount">0</span></summary><div class="stack">${variablePicker(t.vars)}</div></details>
    <details><summary>任务参数与目录权限</summary><div class="stack">
    <label>任务参数 · 每行一个<textarea name="args" rows="3">${html(t.args.join('\n'))}</textarea></label>
    ${field('工作子目录 · 选填', 'cwd', t.cwd, 'placeholder="留空自动选择"')}
    <small>填写后从任务独立工作区下的指定子目录运行，脚本权限不变。额外只读目录包含其所有子目录。</small>
    <div id="readDirs">${readDirs(t.read_dirs)}</div>${btn('browse', '选择只读目录', 'read_dirs', '', 'folder')}
    </div></details>
    <details><summary>前置与后置命令</summary><div class="stack command">
    <label>前置命令<textarea name="before" rows="3" spellcheck="false" autocapitalize="off" placeholder="mkdir -p output">${html(t.before)}</textarea></label>
    <label>后置命令<textarea name="after" rows="3" spellcheck="false" autocapitalize="off" placeholder="bash ./cleanup.sh">${html(t.after)}</textarea></label>
    <small>两项均可留空，分别使用独立的 Bash 进程。可用 <code>"$SDECK_FILE"</code> 和 <code>"$@"</code> 引用任务文件和参数。前置失败会跳过主任务，返回非零退出码后仍执行后置命令。</small>
    </div></details>
    <details><summary>重试与执行策略</summary><div class="stack">
    <div class="pair">${num('重试次数', 'retries', t) + num('重试间隔（秒）', 'interval', t) + num('随机延迟上限（秒）', 'jitter', t) + num('保留记录 · 0 使用全局上限', 'keep', t)}
    </div></div></details>`,
    async (v, fd) => {
      const task = {
        ...t,
        command: v.command === defaultCommand(v.path) ? '' : v.command,
        before: v.before,
        after: v.after,
        cron: v.mode === 'manual' ? '' : v.mode === 'startup' ? '@startup' : v.cron.trim(),
        args: v.args ? v.args.split(/\r?\n/) : [],
        vars: fd.getAll('vars'),
        read_dirs: fd.getAll('read_dirs'),
      }
      for (const k of ['path', 'name', 'note', 'cwd']) task[k] = v[k].trim()
      for (const k of ['retries', 'timeout', 'interval', 'keep', 'jitter']) task[k] = Number(v[k])
      for (const k of ['enabled', 'parallel', 'pinned']) task[k] = fd.has(k)
      await setItem('tasks', key, task)
    },
  )
  const f = form.elements
  let auto = defaultCommand(t.path)
  function updateCommand(reset = false) {
    const next = defaultCommand(f.path.value)
    if (reset || !f.command.value.trim() || f.command.value === auto) f.command.value = next
    auto = next
    f.command.required = !f.path.value
    $('#resetCommand').hidden = !f.path.value
    $('#javaHint').hidden = fileKind(f.path.value) !== 'JAR'
    const path = f.path.value.trim()
    const dir = parentPath(path)
    $('#directoryHint').textContent = dir
      ? `默认从「${dir}/」运行，可读写和执行该目录及子目录中的文件，包括其他脚本。`
      : path
        ? '根目录下的脚本默认只能读取自身，工作目录为任务独立工作区。'
        : '纯命令默认从任务独立工作区运行。'
  }
  f.path.oninput = () => updateCommand()
  $('#resetCommand').onclick = () => updateCommand(true)
  updateCommand()
  bindVariables()
  f.mode.onchange = () => {
    f.cron.required = f.mode.value === 'cron'
    $('#plan').hidden = !f.cron.required
  }
  f.mode.onchange()
  f.preset.onchange = () => {
    if (f.preset.value) f.cron.value = f.preset.value
  }
}
async function resourceModal(key) {
  const section = page
  const item = cfg[section].find((v) => keyOf(v) === key)
  const action = item ? '编辑' : '新建'
  if (section === 'variables') {
    const v = item || { id: uid(), enabled: true, tags: [] }
    let original = ''
    modal(
      item ? '编辑变量 · ' + variableLabels().get(item) : '新建变量',
      field('名称', 'name', v.name, 'required pattern="[A-Za-z_][A-Za-z0-9_]*" ' + (item ? 'readonly' : '')) +
        `<label>变量值${item ? ' · 留空保持原值' : ''}<textarea rows="3" name="value" spellcheck="false" autocomplete="off" ${item ? '' : 'required'}></textarea></label>` +
        field('标签 · 用逗号分隔', 'labels', v.tags.join(', '), 'placeholder="例如：日报，财务"') +
        `<div class="row tagChoices">${variableTags()
          .map((t) => `<button type="button" aria-pressed="${v.tags.includes(t)}">${html(t)}</button>`)
          .join('')}</div>` +
        field('备注', 'note', v.note) +
        check('启用', 'enabled', v.enabled),
      (data, fd) =>
        setItem(section, key, {
          id: v.id,
          name: data.name,
          note: data.note,
          enabled: fd.has('enabled'),
          value: data.value && data.value !== original ? data.value : null,
          tags: parseTags(data.labels),
        }),
    )
    const input = form.elements.labels
    const buttons = $$('.tagChoices button', form)
    input.oninput = () => {
      const tags = parseTags(input.value)
      for (const button of buttons)
        button.setAttribute('aria-pressed', String(tags.includes(button.textContent)))
    }
    for (const button of buttons)
      button.onclick = () => {
        const tags = new Set(parseTags(input.value))
        if (!tags.delete(button.textContent)) tags.add(button.textContent)
        input.value = [...tags].join(', ')
        input.oninput()
      }
    if (item) {
      const editor = form.elements.value
      const save = $('[type=submit]', form)
      editor.disabled = save.disabled = true
      editor.placeholder = '正在读取变量值…'
      try {
        const value = await api('variables/value', { key, revision: formRevision })
        if (!editor.isConnected) return
        editor.value = value
        original = editor.value
        editor.placeholder = ''
        editor.disabled = save.disabled = false
      } catch (e) {
        if (!editor.isConnected) return
        editor.placeholder = '读取失败，请重新打开'
        throw e
      }
    }
  } else if (section === 'channels') {
    const c = item || {
      id: uid(),
      enabled: true,
      kind: 'webhook',
      trigger: 'failure',
      tasks: [],
      template: '{name} · {status} · {duration} ms\n{log}',
    }
    modal(
      action + '通知渠道',
      field('名称', 'name', c.name, 'required') +
        select('服务', 'kind', types, c.kind) +
        field(
          '完整推送 URL' + (item ? ' · 留空保持不变' : ''),
          'url',
          '',
          item ? 'autocomplete="off"' : 'required autocomplete="off"',
          'password',
        ) +
        select('触发条件', 'trigger', triggers, c.trigger) +
        field('日志需包含', 'filter', c.filter, 'placeholder="留空不过滤"') +
        `<label>通知模板<textarea rows="4" name="template" required>${html(c.template)}</textarea></label>` +
        many('绑定任务 · 不选则全部', 'tasks', cfg.tasks, c.tasks) +
        check('启用', 'enabled', c.enabled),
      (data, fd) =>
        setItem(section, key, {
          ...data,
          id: c.id,
          url: data.url || null,
          tasks: fd.getAll('tasks'),
          enabled: fd.has('enabled'),
        }),
    )
  }
}
function newFile(dir = false) {
  const prefix = joinPath(fileBrowser.path, '')
  modal(
    dir ? '新建目录' : '新建文件',
    field('相对路径', 'path', prefix, 'required autofocus placeholder="scripts/daily.py"'),
    async (v) => {
      const path = v.path.trim()
      const res = await api('files', { path, op: dir ? 'mkdir' : 'save', text: '' })
      await fileBrowser.load(parentPath(path), 0)
      if (!dir) {
        editor = { path, hash: res.hash, text: '' }
        showFile()
        $('#source').focus()
      }
    },
    '创建',
  )
}
function configure() {
  modal(
    '数据与会话',
    num('每页条数 · 5–200', 'page_size', cfg, 5) +
      num('会话小时数 · 1–8760', 'session_hours', cfg, 1) +
      num('执行记录上限 · 1–100000', 'history_limit', cfg, 1) +
      num('消息记录上限 · 1–10000', 'message_limit', cfg, 1),
    (v) => {
      const next = { ...cfg }
      for (const [k, n] of Object.entries(v)) next[k] = Number(n)
      if (next.history_limit < cfg.history_limit && !confirm('降低上限将清理较早的执行记录，继续吗？'))
        throw new Error('已取消')
      return persist(next, formRevision)
    },
  )
}
function systemCommands() {
  modal(
    '系统命令权限',
    `<small>所有脚本、自定义命令和前后置命令共用此清单。保存后对新启动的任务生效。</small>
    <div class="command">
      <div class="row"><label for="systemCommands">允许的目录或命令 · 每行一项</label><span class="spacer"></span><button id="resetCommands" class="link" type="button">恢复默认</button></div>
      <textarea id="systemCommands" name="system_commands" rows="6" spellcheck="false" autocapitalize="off" placeholder="ffmpeg&#10;/usr/bin/Xvfb">${html(cfg.system_commands.join('\n'))}</textarea>
    </div>
    <small>支持 /usr/local/bin、/usr/bin 和 /bin。授权目录会允许读取和执行其中的所有程序，包括以后安装的程序。只允许个别命令时，请移除目录，填写命令名或完整路径，区分大小写。</small>
    <small>清空后仍保留任务文件、Bash、Python 3、Node.js、Java 和依赖目录的基础权限。此处不安装软件，也不授予其他目录的读写权限。</small>`,
    (v) => {
      const system_commands = [...new Set(v.system_commands.split('\n').map((s) => s.trim()).filter(Boolean))]
      return persist({ ...cfg, system_commands }, formRevision)
    },
  )
  $('#resetCommands').onclick = () => (form.elements.system_commands.value = '/usr/bin\n/usr/local/bin')
}
function proxySettings() {
  const current = state.install_proxy
  modal(
    '下载代理',
    field('HTTP 或 HTTPS 代理地址', 'proxy', '', 'maxlength="2048" autocomplete="new-password" spellcheck="false" placeholder="http://192.168.1.2:7890"', 'password') +
      (current ? `<small>当前代理 ${html(current)}，留空保留。</small>` + check('停用并清除代理', 'clear', false) : '') +
      '<small>用于 APT、启动安装脚本、npm 和 pip。已开始的操作不受影响。地址加密保存，安装脚本可读取代理凭据。</small>',
    (v) => {
      const install_proxy = v.clear ? '' : v.proxy.trim()
      if (!v.clear && !install_proxy) return
      return persist({ ...cfg, install_proxy }, formRevision)
    },
  )
  if (current) form.elements.clear.onchange = () => (form.elements.proxy.disabled = form.elements.clear.checked)
}
async function enqueueInstall(url, payload) {
  const { position } = await api(url, payload)
  toast(position === 1 ? '已提交后台处理' : `已加入队列，前面还有 ${position - 1} 项`)
}
function manage(action, runtime, items) {
  return enqueueInstall('packages', { action, runtime, packages: items })
}
function startupInstall() {
  const user = state.install_uid === 0 ? 'root（UID 0）' : `UID ${state.install_uid}`
  const pending = cfg.install_script.trim() && !cfg.install_script_confirmed
  const action = pending ? '确认并执行' : '保存并执行'
  modal(
    '启动安装',
    `<label>系统库 · Debian 包名，每行一个<textarea name="libraries" rows="4" spellcheck="false" placeholder="libgl1&#10;libglib2.0-0t64">${html(cfg.system_packages.join('\n'))}</textarea></label>
    <small>APT 只补装缺失的包，需要 root 和可写的根文件系统。移出清单不会卸载软件包。</small>
    <label>安装脚本 · Bash<textarea name="install_script" rows="6" spellcheck="false" autocapitalize="off" maxlength="16384" placeholder="playwright install chromium">${html(cfg.install_script)}</textarea></label>
    <small class="danger">安装脚本及其调用的程序以 SDeck 运行用户 ${html(user)} 的权限执行，不受任务沙箱限制，可读写面板数据库和密钥。仅使用可信脚本和依赖。</small>
    <small>${pending ? '脚本待确认，请先检查内容。确认后' : '保存后'}加入后台队列，每次启动时再次执行。先补装系统库，再运行脚本，总限时 10 分钟。两项均可留空。</small>`,
    async (v) => {
      const button = $('[type=submit]', form)
      const system_packages = [...new Set(v.libraries.split(/[\s,]+/).filter(Boolean))]
      const install_script = v.install_script.trim() ? v.install_script : ''
      if (pending || system_packages.join('\n') !== cfg.system_packages.join('\n') || install_script !== cfg.install_script) {
        await persist({ ...cfg, system_packages, install_script, install_script_confirmed: !!install_script }, formRevision)
        if (button.isConnected) formRevision = state.revision
      }
      if (!system_packages.length && !install_script) return
      await enqueueInstall('packages/system', {})
    },
    action,
  )
}
function install() {
  modal(
    '安装依赖',
    select('环境', 'runtime', { node: 'Node.js · npm', python: 'Python · pip' }, 'node') +
      '<label>依赖名 · 每行一个<textarea name="items" rows="6" required placeholder="axios&#10;dayjs@1.11.13"></textarea></label>',
    (v) => manage('install', v.runtime, v.items.trim().split(/\s+/)),
    '安装',
  )
  form.elements.runtime.onchange = () =>
    (form.elements.items.placeholder =
      form.elements.runtime.value === 'node' ? 'axios\ndayjs@1.11.13' : 'requests\nclick==8.2.1')
}
function showLog(id) {
  live?.close()
  modal(
    '执行日志 #' + id,
    `<div class="row"><small id="logState">连接中</small><span class="spacer"></span>${btn('copyLog', '复制', '', '', 'copy')}${btn('stop', '停止', id, 'danger', 'stop')}</div><pre id="log" tabindex="0" aria-live="polite"></pre>`,
  )
  const output = $('#log'),
    status = $('#logState'),
    stop = $('[data-act=stop]', form)
  stop.hidden = true
  const source = (live = new EventSource('/api/output/' + id))
  source.onmessage = (e) => {
    const { append, done } = JSON.parse(e.data)
    const bottom = output.scrollHeight - output.clientHeight - output.scrollTop < 60
    if (append) output.append(document.createTextNode(append))
    if (bottom) output.scrollTop = output.scrollHeight
    status.textContent = done ? '执行结束' : '正在执行'
    stop.hidden = done
    if (done) {
      source.close()
      if (!output.textContent) output.textContent = '（无输出）'
    }
  }
  source.onerror = () => {
    source.close()
    status.textContent = '日志连接中断，请重新打开'
  }
}
async function remove(keys) {
  if (page === 'files') {
    const recursive = keys[0].endsWith('/')
    const path = recursive ? keys[0].slice(0, -1) : keys[0]
    if (!confirm(recursive ? `确定删除目录「${path}」及其中的所有文件和子目录？` : `确定删除文件「${path}」？`)) return
    if (editingPath(path) && !discard()) return
    await api('files', { op: 'delete', path, recursive })
    if (editingPath(path)) {
      editor = null
      dirty = false
      $('#codePane').innerHTML = editorEmpty()
    }
    return fileBrowser?.load()
  }
  if (!confirm(`确定删除选中的 ${keys.length} 项？`)) return
  const next = structuredClone(cfg)
  const keep = (v) => !keys.includes(keyOf(v))
  next[page] = next[page].filter(keep)
  if (page === 'variables') for (const t of next.tasks) t.vars = t.vars.filter((id) => !keys.includes(id))
  if (page === 'tasks')
    for (const c of next.channels) {
      const was = c.tasks.length
      c.tasks = c.tasks.filter(keep)
      if (was && !c.tasks.length) c.enabled = false
    }
  offset = 0
  await persist(next)
}
function pickFiles(mode) {
  const folder = fileBrowser?.path || ''
  const input = $('#upload')
  input.accept = mode === 'upload' ? '' : '.zip'
  input.multiple = mode !== 'restore'
  input.value = ''
  input.onchange = async () => {
    const status = $('#transfer')
    try {
      const selected = [...input.files]
      for (const [index, file] of selected.entries()) {
        if (status) {
          status.hidden = false
          status.textContent = `正在传输 ${index + 1}/${selected.length} · ${file.name} · ${fileSize(file.size)}`
        }
        if (mode === 'restore') {
          if (!confirm('恢复将替换脚本和配置。安装脚本需在「启动安装」中重新确认后才会执行。仅导入可信备份。继续吗？')) return
          await api('restore', file)
        } else if (mode === 'extract') {
          const path = prompt('解压到新目录', joinPath(folder, file.name.replace(/\.zip$/i, '')))
          if (!path) continue
          await api('extract?' + new URLSearchParams({ path }), file)
        } else {
          if (file.size > 1024 ** 3) throw new Error('单文件超过 1 GiB')
          await api('file?' + new URLSearchParams({ path: joinPath(folder, file.name) }), file, 'PUT')
        }
      }
      if (mode === 'restore') await refresh(true)
      toast('导入完成')
    } catch (e) {
      fail(e)
    } finally {
      if (status) status.hidden = true
      if (page === 'files') await fileBrowser.load()
    }
  }
  input.click()
}
async function action(act, id) {
  switch (act) {
    case 'menu':
      document.body.classList.toggle('open')
      break
    case 'theme':
      applyTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark')
      break
    case 'logout':
      if (discard()) {
        await api('logout', {})
        location.replace('/')
      }
      break
    case 'close':
      dialog.close()
      break
    case 'new':
      if (page === 'home' || page === 'tasks') return taskModal()
      if (page === 'files') {
        if (discard()) newFile()
        return
      }
      if (page === 'packages') return install()
      return resourceModal()
    case 'proxy':
      return proxySettings()
    case 'reloadPackages':
      packages = null
      return render()
    case 'libraries':
      return startupInstall()
    case 'editTags':
      return editTags()
    case 'edit':
      return resourceModal(id)
    case 'delete':
      return remove([id])
    case 'removeMany':
      return remove([...selection])
    case 'enable':
    case 'disable':
    case 'toggle': {
      const next = structuredClone(cfg)
      for (const t of next.tasks) {
        if (act === 'toggle') {
          if (t.id === id) t.enabled = !t.enabled
        } else if (selection.has(t.id)) t.enabled = act === 'enable'
      }
      return persist(next)
    }
    case 'task':
      return taskModal(id)
    case 'schedule':
      if (dirty) await saveFile()
      return taskModal('', id)
    case 'logs':
      return navigate('history', id)
    case 'run':
      return showLog((await api('run/' + id, {})).id)
    case 'output':
      return showLog(id)
    case 'stop':
      await api('stop/' + id, {})
      toast('已请求停止')
      break
    case 'test':
      await api('notify/' + id, {})
      toast('测试通知已发送')
      break
    case 'copyLog':
      await navigator.clipboard.writeText($('#log').textContent)
      toast('已复制')
      break
    case 'open':
      return openFile(id)
    case 'saveFile':
      return saveFile()
    case 'browse':
      return browse(id)
    case 'mkdir':
      newFile(true)
      break
    case 'rename':
      modal('重命名或移动', field('目标路径', 'path', id, 'required'), async (v) => {
        await api('files', { op: 'rename', path: id, to: v.path })
        if (editingPath(id)) {
          editor.path = v.path + editor.path.slice(id.length)
          if (editor.text === null) showFile()
          else {
            $('.tools b').textContent = editor.path
            $('#source').oninput()
            $('[data-act=schedule]').dataset.id = editor.path
            $('.tools a').href = '/api/download?' + new URLSearchParams({ path: editor.path })
          }
        }
        await fileBrowser.load()
        await refresh()
      })
      break
    case 'upload':
    case 'extract':
    case 'restore':
      pickFiles(act)
      break
    case 'prefs':
      configure()
      break
    case 'systemCommands':
      return systemCommands()
    case 'reinstall':
    case 'uninstall': {
      const { runtime, name, version } = packages.items[id]
      if (confirm(`确定${act === 'reinstall' ? '重装' : '卸载'} ${name}？`))
        await manage(act === 'reinstall' ? 'reinstall' : 'remove', runtime, [
          name + (act === 'reinstall' ? (runtime === 'node' ? '@' : '==') + version : ''),
        ])
      break
    }
    case 'read':
      await api('messages', {})
      return refresh(true)
    case 'clear':
      if (confirm('确定清空记录？')) {
        await api(page, undefined, 'DELETE')
        offset = 0
        return refresh(true)
      }
      break
    case 'prev':
      offset--
      return render()
    case 'next':
      offset++
      return render()
  }
}
async function render() {
  if (!cfg) return
  const token = ++renderId
  $('#crumb').textContent = labels[page]
  document.title = labels[page] + ' · SDeck'
  for (const a of $$('nav a')) {
    if (a.hash === '#' + page) a.setAttribute('aria-current', 'page')
    else a.removeAttribute('aria-current')
  }
  let data
  if (page === 'history' || page === 'messages' || page === 'home') {
    const params = new URLSearchParams({ page: offset, q: query, status: filter, task: historyTask })
    data = await api((page === 'messages' ? 'messages' : 'history') + '?' + params)
  } else if (page === 'packages' && !packages && !packageRequest) {
    const request = (packageRequest = api('packages'))
    request.catch((e) => ({ error: e.message })).then((result) => {
      if (packageRequest !== request) return
      packageRequest = null
      packages = result
      if (page === 'packages') render().catch(fail)
    })
  }
  if (token !== renderId) return
  const active = document.activeElement
  const cursor = active.id === 'search' ? [active.selectionStart, active.selectionEnd] : null
  const focus = active.closest('main') && active.dataset.act
  switch (page) {
    case 'home':
      main.innerHTML = home(data.rows)
      break
    case 'tasks':
      main.innerHTML = tasks()
      break
    case 'files':
      main.innerHTML = filePage()
      fileBrowser = directoryBrowser($('#tree'))
      if (editor) showFile()
      break
    case 'settings':
      main.innerHTML = settings()
      break
    case 'packages':
      main.innerHTML = deps()
      break
    case 'history':
    case 'messages':
      main.innerHTML = records(data)
      break
    default:
      main.innerHTML = resources()
  }
  if (cursor && $('#search')) {
    $('#search').focus({ preventScroll: true })
    $('#search').setSelectionRange(...cursor)
  }
  if (focus)
    $$('main [data-act]')
      .find((e) => e.dataset.act === focus && e.dataset.id === active.dataset.id)
      ?.focus({ preventScroll: true })
  if ($('#pickAll')) $('#pickAll').checked = !!$('.pick') && $$('.pick').every((el) => el.checked)
}
let requestId = 0
async function refresh(force = false) {
  const token = ++requestId
  const result = await api('state')
  if (token !== requestId) return
  const updated = result.revision !== state?.revision
  const previous = state?.installs
  const finished = result.installs.revision !== previous?.revision
  const installing = finished || result.installs.stage !== previous?.stage || result.installs.queue.length !== previous?.queue.length
  if (updated || finished) packages = packageRequest = null
  if (!fmt || state?.timezone !== result.timezone || state?.zone !== result.zone) {
    let timeZone = result.timezone
    try {
      new Intl.DateTimeFormat('zh-CN', { timeZone })
    } catch {
      timeZone = result.zone
    }
    fmt = new Intl.DateTimeFormat('zh-CN', {
      timeZone,
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hour12: false,
    })
    day = new Intl.DateTimeFormat('zh-CN', { timeZone, dateStyle: 'full' })
  }
  state = result
  cfg = state.config
  $('#identity').textContent = state.user
  $('#avatar').textContent = state.user.slice(0, 1).toUpperCase()
  $('#mail').classList.toggle('unread', state.stats.unread > 0)
  if (page === 'files' && $('#codePane')) {
    if (force) await fileBrowser.load()
    return
  }
  if (force || updated || (page === 'packages' && installing) || ['home', 'history', 'messages', 'tasks'].includes(page))
    await render()
}
function navigate(target, task = '') {
  if (page === 'files' && !discard()) {
    history.replaceState(null, '', '#files')
    return
  }
  fileBrowser?.close()
  fileBrowser = null
  editor = null
  dirty = false
  page = target
  if (route() !== target) history.pushState(null, '', '#' + target)
  historyTask = task
  query = filter = ''
  offset = 0
  selection.clear()
  document.body.classList.remove('open')
  window.scrollTo(0, 0)
  main.innerHTML = '<p role="status">加载中…</p>'
  return render()
}
function applyTheme(theme) {
  document.documentElement.dataset.theme = theme
  localStorage.setItem('theme', theme)
}
let searchTimer
document.addEventListener('input', (e) => {
  if (e.target.id !== 'search' || e.isComposing) return
  query = e.target.value
  offset = 0
  clearTimeout(searchTimer)
  if (['history', 'messages'].includes(page)) searchTimer = setTimeout(() => render().catch(fail), 160)
  else render().catch(fail)
})
main.onchange = (e) => {
  const el = e.target
  if (el.id === 'filter') filter = el.value
  else if (el.name === 'historyTask') historyTask = el.value
  else if (el.id === 'pickAll' || el.classList.contains('pick')) {
    const boxes = el.id === 'pickAll' ? $$('.pick') : [el]
    for (const box of boxes) selection[el.checked ? 'add' : 'delete'](box.dataset.key)
    render().catch(fail)
    return
  } else return
  offset = 0
  render().catch(fail)
}
document.onclick = async (e) => {
  const target = e.target.closest('[data-act]')
  if (e.target.closest('nav a,aside a')) document.body.classList.remove('open')
  if (!target) return
  const { act, id } = target.dataset
  if (target.tagName === 'BUTTON') target.disabled = true
  try {
    await action(act, id)
  } catch (err) {
    fail(err)
  } finally {
    target.disabled = false
  }
}
window.onhashchange = () => navigate(route())?.catch(fail)
window.onbeforeunload = (e) => {
  if (dirty) {
    e.preventDefault()
    e.returnValue = true
  }
}
document.onkeydown = (e) => {
  if (e.key === 'Escape') document.body.classList.remove('open')
}
async function init() {
  applyTheme(
    localStorage.getItem('theme') || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'),
  )
  $('nav').innerHTML = Object.entries(labels)
    .map(
      ([key, text]) =>
        (({
          home: '<small>工作空间</small>',
          variables: '<small>资源</small>',
          channels: '<small>管理</small>',
        })[key] || '') + `<a href="#${key}">${icon(key)}${text}</a>`,
    )
    .join('')
  for (const name of ['logout', 'theme', 'menu'])
    $('#shell :is(aside,header) [data-act=' + name + ']').innerHTML = icon(name)
  $('#mail').innerHTML = icon('messages')
  await refresh(true)
  $('#loading').hidden = true
  $('#shell').hidden = false
  let timer
  let initial = true
  stream = new EventSource('/api/events')
  stream.onmessage = (e) => {
    $('#online').textContent = '已连接'
    $('#online').classList.add('active')
    if ((!initial || Number(e.data) !== state.event) && !timer)
      timer = setTimeout(() => {
        timer = null
        refresh().catch(fail)
      }, 120)
    initial = false
  }
  stream.onerror = () => {
    $('#online').textContent = '重新连接中'
    $('#online').classList.remove('active')
    if (stream.readyState === EventSource.CLOSED) refresh().catch(fail)
  }
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && !$('#shell').hidden) refresh().catch(fail)
  })
}
init().catch((e) => {
  if ($('#login').hidden) $('#loading').textContent = e.message
})
