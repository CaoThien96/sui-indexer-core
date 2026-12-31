// suix dash page: renders /api/status samples from the SSE stream and 24 h charts from
// /api/history. No framework, no build step.
(function () {
  'use strict';
  var TOKEN = document.querySelector('meta[name="suix-dash-token"]').content;
  var DAY_MS = 24 * 3600 * 1000;
  var BUCKET_MS = 60000;
  var buckets = [];

  function $(id) { return document.getElementById(id); }
  function setText(id, text) { $(id).textContent = text; }
  function num(n) { return n == null ? '—' : Number(n).toLocaleString('en-US'); }
  function bytes(n) {
    if (n == null) return '—';
    var u = ['B', 'KB', 'MB', 'GB', 'TB'], i = 0, v = Number(n);
    while (v >= 1000 && i < u.length - 1) { v /= 1000; i++; }
    return v.toFixed(i ? 2 : 0) + ' ' + u[i];
  }
  function when(ms) { return ms == null ? '—' : new Date(ms).toLocaleString(); }
  function pill(id, text, cls) { var el = $(id); el.textContent = text; el.className = 'pill ' + cls; }

  // ProcessState nests as {"state":"stopped","reason":{"reason":...}}; the server also sends a
  // readable label ("running", "stopped: <reason>", ...), which is what the page shows.
  function stateName(p) {
    var s = p && p.state;
    return typeof s === 'string' ? s : (s && s.state) || 'unknown';
  }
  function stateLabel(p) { return p && p.label ? p.label : stateName(p); }
  function stateCls(p) {
    var s = stateName(p);
    if (s === 'running') return 'ok';
    if (s === 'never_started') return 'off';
    if (s === 'not_responding') return 'warn';
    return 'bad';
  }
  function errorText(p) {
    if (!p) return '';
    var parts = [];
    if (p.last_error) parts.push('latest ' + p.last_error.level + ' ' + when(p.last_error.at_ms) + ': ' + p.last_error.message);
    if (p.exit) parts.push('exit ' + when(p.exit.at_ms) + ': ' + p.exit.reason);
    return parts.length ? parts.join(' · ') : 'no error';
  }

  function archiveText(a) {
    if (!a || typeof a === 'string' || !a.data) return 'no archive data yet';
    var d = a.data;
    var s = d.streams + ' streams (ceiling ' + d.ceiling + ', in flight ' + d.in_flight + ')';
    if (d.paused) s += ' · paused';
    if (d.pause_left_ms != null) s += ' · 429 pause ' + (d.pause_left_ms / 1000).toFixed(1) + ' s';
    s += ' · ok ' + num(d.fetch_ok_total) + ' · 429 ' + num(d.fetch_429_total) + ' · err ' + num(d.fetch_err_total);
    return s;
  }

  function appliedText(view, file, proc) {
    if (stateName(proc) !== 'running') return 'not running';
    if (!view || typeof view === 'string' || !view.applied) return 'no control applied yet';
    var a = view.applied;
    var same = a.paused === file.paused && a.max_streams === file.max_streams;
    var vals = 'paused=' + a.paused + ', max_streams=' + (a.max_streams == null ? 'cap' : a.max_streams);
    return (same ? 'applied ✓ ' : 'not applied yet: ') + vals;
  }

  function renderAlerts(alerts) {
    var names = { lag: 'Live lag', store: 'Store size', free: 'Free space' };
    var ids = { lag: 'alert-lag', store: 'alert-store', free: 'alert-free' };
    (alerts || []).forEach(function (a) {
      var el = ids[a.id] && $(ids[a.id]);
      if (!el) return;
      el.className = 'alert' + (a.firing ? ' firing' : '');
      var value = a.value_text || (a.value == null ? '—' :
        a.id === 'lag' ? a.value.toFixed(1) + ' s' :
        a.id === 'store' ? a.value.toFixed(1) + ' %' : bytes(a.value));
      var thr = a.id === 'lag' ? '> ' + a.threshold + ' s' : a.id === 'store' ? '>= ' + a.threshold + ' %' : '< ' + bytes(a.threshold);
      el.innerHTML = '';
      var row = document.createElement('div'); row.className = 'row';
      var name = document.createElement('span'); name.className = 'name'; name.textContent = names[a.id] || a.id;
      var p = document.createElement('span'); p.className = 'pill ' + (a.firing ? 'bad' : 'ok'); p.textContent = a.firing ? 'firing' : 'ok';
      row.appendChild(name); row.appendChild(p);
      var det = document.createElement('div'); det.className = 'detail'; det.textContent = 'now ' + value + ' · fires ' + thr;
      el.appendChild(row); el.appendChild(det);
    });
  }

  function renderRanges(id, list, cls, label) {
    var ul = $(id);
    ul.innerHTML = '';
    (list || []).forEach(function (r) {
      var li = document.createElement('li');
      var tag = document.createElement('span'); tag.className = 'tag ' + cls; tag.textContent = label;
      var rng = document.createElement('span'); rng.className = 'rng'; rng.textContent = num(r[0]) + ' – ' + num(r[1]);
      var cnt = document.createElement('span'); cnt.className = 'cnt'; cnt.textContent = num(r[1] - r[0] + 1) + ' cp';
      li.appendChild(tag); li.appendChild(rng); li.appendChild(cnt);
      ul.appendChild(li);
    });
  }

  function render(s) {
    setText('sampled-at', when(s.sampled_at_ms));
    renderAlerts(s.alerts);

    var lp = s.processes.live, bp = s.processes.backfill;
    pill('live-state', stateLabel(lp), stateCls(lp));
    setText('live-tip', num(s.live.tip));
    setText('live-hi', num(s.live.live_hi));
    setText('live-lag-s', s.live.lag_s == null ? 'no live data' : s.live.lag_s.toFixed(1));
    setText('live-lag-cp', s.live.lag_cp != null && s.live.lag_cp <= 0 ?
      'at tip (' + num(s.live.lag_cp) + ', tip ' + Math.round((s.sampled_at_ms - s.live.tip_at_ms) / 1000) + ' s old)' :
      num(s.live.lag_cp));
    setText('live-fullnode-error', s.live.fullnode_error ? 'full node: ' + s.live.fullnode_error : '');

    pill('backfill-state', stateLabel(bp), stateCls(bp));
    var pr = s.backfill.progress;
    if (pr && pr.counted) {
      setText('backfill-progress', (pr.counted.ratio * 100).toFixed(4) + ' %');
      setText('backfill-progress-detail', num(pr.counted.n) + ' of ' + num(pr.counted.d) + ' checkpoints');
    } else {
      setText('backfill-progress', 'not started');
      setText('backfill-progress-detail', '');
    }
    setText('backfill-chunks', num(s.backfill.finished_chunks) + ' of ' + num(s.backfill.plan_chunks));
    var c = s.backfill.current_chunk;
    setText('backfill-current-chunk', c ? num(c.lo) + ' – ' + num(c.hi) + ' · committed ' + num(c.committed_wm) + ' · ' + (c.chunk_pct * 100).toFixed(1) + ' %' : '—');
    setText('backfill-budget', bytes(s.storage.store_bytes) + ' of ' + bytes(s.storage.backfill_max_bytes));
    setText('backfill-exit', bp.exit ? bp.exit.reason : '—');
    setText('coverage-l0', num(s.coverage.l0));
    setText('coverage-floor', num(s.coverage.floor));
    setText('coverage-stored', num(s.coverage.stored_checkpoints));
    renderRanges('coverage-ranges', s.coverage.ranges, 'stored', 'stored');
    renderRanges('coverage-missing', s.coverage.missing, 'missing', 'missing');

    var st = s.storage;
    setText('storage-bytes', bytes(st.store_bytes) + ' (' + (100 * st.store_bytes / st.store_max_bytes).toFixed(1) + ' %)');
    setText('storage-source', st.store_bytes_source);
    setText('storage-max', bytes(st.store_max_bytes));
    setText('storage-backfill-max', bytes(st.backfill_max_bytes));
    setText('storage-free', bytes(st.free_bytes));
    $('storage-meter').firstElementChild.style.width = Math.min(100, 100 * st.store_bytes / st.store_max_bytes) + '%';

    pill('proc-live-state', stateLabel(lp), stateCls(lp));
    setText('proc-live-error', errorText(lp));
    pill('proc-backfill-state', stateLabel(bp), stateCls(bp));
    setText('proc-backfill-error', errorText(bp));

    setText('archive-live', archiveText(s.archive.live));
    setText('archive-backfill', archiveText(s.archive.backfill));
    setText('archive-429', num(s.archive.count_429_window));
    $('archive-429-note').hidden = s.archive.count_429_window == null;
    setText('archive-download', s.archive.download_bps == null ? '—' : bytes(s.archive.download_bps) + '/s');
    setText('archive-fetch', s.archive.fetch_cps == null ? '—' : s.archive.fetch_cps.toFixed(1));

    var f = s.control.file;
    setText('control-paused', String(f.paused));
    // While paused, the pause copy is highlighted: live_hi can keep advancing.
    $('pause-copy').style.borderColor = f.paused ? '#f5b942' : '';
    setText('control-max-streams', f.max_streams == null ? 'cap (not set)' : String(f.max_streams));
    setText('control-parse-error', f.parse_error ? 'control.toml does not parse: ' + f.parse_error : '');
    setText('control-applied-live', appliedText(s.control.applied_by_live, f, lp));
    setText('control-applied-backfill', appliedText(s.control.applied_by_backfill, f, bp));

    extendHistory(s);
  }

  // ---------- charts ----------

  function extendHistory(s) {
    var start = s.sampled_at_ms - s.sampled_at_ms % BUCKET_MS;
    var last = buckets[buckets.length - 1];
    var delta = 0;
    if (!last || last.start_ms !== start) {
      last = { start_ms: start, max_lag_s: null, last_store_bytes: 0, last_free_bytes: 0, mean_download_bps: null, mean_streams: null, sum_429: 0, _n: 0, _429: s.archive.count_429_window };
      buckets.push(last);
    } else if (last._429 != null && s.archive.count_429_window != null) {
      delta = Math.max(0, s.archive.count_429_window - last._429);
    }
    last._429 = s.archive.count_429_window;
    last.sum_429 += delta;
    var n = (last._n || 0) + 1;
    if (s.live.lag_s != null) last.max_lag_s = last.max_lag_s == null ? s.live.lag_s : Math.max(last.max_lag_s, s.live.lag_s);
    last.last_store_bytes = s.storage.store_bytes;
    last.last_free_bytes = s.storage.free_bytes;
    if (s.archive.download_bps != null) last.mean_download_bps = ((last.mean_download_bps || 0) * (n - 1) + s.archive.download_bps) / n;
    if (s.archive.streams_total != null) last.mean_streams = ((last.mean_streams || 0) * (n - 1) + s.archive.streams_total) / n;
    last._n = n;
    var cutoff = s.sampled_at_ms - DAY_MS;
    while (buckets.length && buckets[0].start_ms < cutoff) buckets.shift();
    drawCharts(s.sampled_at_ms);
  }

  var lastDraw = 0;
  function drawCharts(now) {
    if (now - lastDraw < 5000) return;
    lastDraw = now;
    var x0 = now - DAY_MS;
    line('chart-lag', [[buckets.map(function (b) { return [b.start_ms, b.max_lag_s]; }), '#5aa9ff']], x0, now, function (v) { return v.toFixed(0) + ' s'; });
    line('chart-store', [[buckets.map(function (b) { return [b.start_ms, b.last_store_bytes]; }), '#5aa9ff']], x0, now, bytes);
    line('chart-rate', [
      [buckets.map(function (b) { return [b.start_ms, b.mean_download_bps]; }), '#5aa9ff'],
      [buckets.map(function (b) { return [b.start_ms, b.mean_streams]; }), '#b28dff', true]
    ], x0, now, function (v) { return bytes(v) + '/s'; });
    var hours = {};
    buckets.forEach(function (b) { var h = b.start_ms - b.start_ms % 3600000; hours[h] = (hours[h] || 0) + b.sum_429; });
    bars('chart-429', hours, x0, now);
  }

  var SVGNS = 'http://www.w3.org/2000/svg';
  function el(name, attrs) {
    var e = document.createElementNS(SVGNS, name);
    Object.keys(attrs).forEach(function (k) { e.setAttribute(k, attrs[k]); });
    return e;
  }
  function frame(svg, top, fmt) {
    svg.innerHTML = '';
    svg.appendChild(el('line', { x1: 40, y1: 180, x2: 635, y2: 180, stroke: '#2a3545' }));
    var t = el('text', { x: 4, y: 16, fill: '#93a1b3', 'font-size': 11 });
    t.textContent = fmt(top);
    svg.appendChild(t);
    var a = el('text', { x: 40, y: 196, fill: '#93a1b3', 'font-size': 11 }); a.textContent = '-24 h'; svg.appendChild(a);
    var b = el('text', { x: 610, y: 196, fill: '#93a1b3', 'font-size': 11 }); b.textContent = 'now'; svg.appendChild(b);
  }
  function line(id, series, x0, x1, fmt) {
    var svg = $(id);
    var top = 0;
    series.forEach(function (s) { if (!s[2]) s[0].forEach(function (p) { if (p[1] != null) top = Math.max(top, p[1]); }); });
    top = top || 1;
    frame(svg, top, fmt);
    series.forEach(function (s) {
      var stop = top;
      if (s[2]) { stop = 0; s[0].forEach(function (p) { if (p[1] != null) stop = Math.max(stop, p[1]); }); stop = stop || 1; }
      var pts = s[0].filter(function (p) { return p[1] != null; }).map(function (p) {
        return (40 + 595 * (p[0] - x0) / (x1 - x0)).toFixed(1) + ',' + (180 - 165 * p[1] / stop).toFixed(1);
      });
      if (pts.length) svg.appendChild(el('polyline', { points: pts.join(' '), fill: 'none', stroke: s[1], 'stroke-width': 1.5 }));
    });
  }
  function bars(id, hours, x0, x1) {
    var svg = $(id);
    var top = 0;
    Object.keys(hours).forEach(function (h) { top = Math.max(top, hours[h]); });
    frame(svg, top || 1, function (v) { return num(v); });
    var w = 595 * 3600000 / (x1 - x0);
    Object.keys(hours).forEach(function (h) {
      var v = hours[h];
      if (!v) return;
      var hgt = 165 * v / (top || 1);
      svg.appendChild(el('rect', { x: (40 + 595 * (Number(h) - x0) / (x1 - x0)).toFixed(1), y: (180 - hgt).toFixed(1), width: Math.max(1, w - 2).toFixed(1), height: hgt.toFixed(1), fill: '#f5b942' }));
    });
  }

  // ---------- controls ----------

  function post(body) {
    setText('control-result', 'sending…');
    fetch('/api/control', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Suix-Dash-Token': TOKEN },
      body: JSON.stringify(body)
    }).then(function (r) {
      return r.json().then(function (j) {
        if (r.ok) setText('control-result', 'written: paused=' + j.paused + ', max_streams=' + (j.max_streams == null ? 'cap' : j.max_streams) + '. live and backfill apply it within 5 s.');
        else setText('control-result', 'refused (' + r.status + '): ' + (j.error || ''));
      });
    }).catch(function (e) { setText('control-result', 'request failed: ' + e); });
  }
  $('btn-pause').addEventListener('click', function () { post({ paused: true }); });
  $('btn-resume').addEventListener('click', function () { post({ paused: false }); });
  $('btn-streams-set').addEventListener('click', function () {
    var v = Number($('streams-input').value);
    post({ max_streams: v });
  });

  // ---------- data ----------

  fetch('/api/history').then(function (r) { return r.json(); }).then(function (h) {
    var live = buckets;
    buckets = (h.buckets || []).concat(live.filter(function (b) { return !h.buckets.length || b.start_ms > h.buckets[h.buckets.length - 1].start_ms; }));
    lastDraw = 0;
    drawCharts(h.now_ms);
  }).catch(function () {});

  var es = new EventSource('/api/events');
  es.addEventListener('sample', function (e) { render(JSON.parse(e.data)); });
  es.onopen = function () { setText('conn-state', 'live'); };
  es.onerror = function () { setText('conn-state', 'reconnecting…'); };
})();
