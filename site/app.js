/* ZEROSAIL: Dive Schedule / Countdown widget
 *
 * Reads a "dive-schedule/v1" document over HTTP (schedule.json by default,
 * polled every 5 s while a dive is active and every 30 s when nothing is
 * scheduled) and falls back to the embedded <script id="schedule-data"> JSON
 * when opened via file:// or if the fetch fails.
 *
 * Feed can be overridden with ?feed=<url> or data-feed="..." on #countdown,
 * but only same-origin relative ./... paths are accepted.
 * Force offline fallback with ?demo=1 (or file://). Preview a state with
 * ?demo=counting, ?demo=diving, or ?demo=surfaced (no feed is fetched).
 *
 * Minimal schema (see README.md for the full contract):
 * {
 *   schema: "dive-schedule/v1", generatedAt: ISO, source: string, announcement: string,
 *   events: [{
 *     id, label, track,
 *     tMinusSeconds: number | null,   // relative to generatedAt (or receive time if absent)
 *     target: ISO | null,             // absolute; wins over tMinusSeconds when present
 *     durationSeconds: number | null,
 *     state: "QUEUED"|"COUNTING"|"DIVING"|"SURFACED"|"STALE",
 *     stale: boolean, note: string
 *   }]
 * }
 *
 * The pure helpers below are exported for node test_app.js. Browser-only
 * lookup, loading, and timers run only when a document is present.
 */
(function () {
  'use strict';

  var DEFAULT_FEED = './schedule.json';
  var POLL_MS = 5000;   // feed refresh while a dive is active
  var POLL_IDLE_MS = 30000; // slower refresh when the dock is quiet
  var TICK_MS = 1000;   // local clock redraw
  var FETCH_TIMEOUT_MS = 4000; // abort a stalled poll before the next one starts
  var MAX_POLL_SECONDS = 3600;

  var el = {};           // filled by boot() in a browser
  var cfg = null;        // filled by boot() in a browser
  var current = null;    // normalized { events, generatedAt, source, announcement }
  var mode = 'loading';
  var lastGoodMs = null; // last successful live load, for relative freshness
  var freshnessKind = 'pending'; // pending | live | embedded | demo | delayed
  var lastAnnounceKey = null;
  var pollTimer = null;
  var tickTimer = null;

  /* ------------------------------------------------------------------ */
  /* Pure helpers (safe to require in node)                              */
  /* ------------------------------------------------------------------ */
  function esc(value) {
    return String(value == null ? '' : value).replace(/[&<>"']/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
    });
  }
  function num(value) {
    if (value === null || value === undefined || value === '') return null;
    var n = Number(value);
    return isFinite(n) ? n : null;
  }
  function pad(n) { return n < 10 ? '0' + n : String(n); }

  /* Strict ISO 8601 date-time parsing. Date.parse() normalizes impossible
   * calendar dates (2026-02-30 silently becomes March 2), so it cannot be
   * used to validate generatedAt. This accepts only a full extended-format
   * date-time with a timezone (YYYY-MM-DDThh:mm:ss[.sss](Z|+hh:mm|-hh:mm)),
   * checks the real calendar date (month lengths, leap years) and the time
   * and offset components, and returns epoch milliseconds or null. */
  function parseIsoTimestamp(value) {
    if (typeof value !== 'string') return null;
    var m = /^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(\.\d+)?([Zz]|[+-]\d{2}:\d{2})$/.exec(value);
    if (!m) return null;
    var year = +m[1], month = +m[2], day = +m[3];
    var hour = +m[4], minute = +m[5], second = +m[6];
    if (month < 1 || month > 12) return null;
    if (hour > 23 || minute > 59 || second > 59) return null;
    var leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
    var monthDays = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if (day < 1 || day > monthDays[month - 1]) return null;
    // Milliseconds: use the first three fractional digits directly. Parsing
    // the whole fraction as a float can round 0.999999999999999999 up to 1
    // and roll the timestamp into the next second.
    var frac = m[7] ? m[7].slice(1, 4) : '';
    var ms = frac ? +((frac + '00').slice(0, 3)) : 0;
    // setUTCFullYear avoids Date.UTC's 1900+year mapping for years 0-99.
    var d = new Date(0);
    d.setUTCFullYear(year, month - 1, day);
    d.setUTCHours(hour, minute, second, ms);
    var epoch = d.getTime();
    var zone = m[8];
    if (zone !== 'Z' && zone !== 'z') {
      var offH = +zone.slice(1, 3), offM = +zone.slice(4, 6);
      if (offH > 23 || offM > 59) return null;
      // RFC 3339: "-00:00" means an unknown local offset, not UTC.
      if (zone.charAt(0) === '-' && offH === 0 && offM === 0) return null;
      var offset = (offH * 60 + offM) * 60000;
      epoch += (zone.charAt(0) === '+' ? -offset : offset);
    }
    return epoch;
  }

  function formatClock(ms) {
    if (ms === null || ms === undefined || !isFinite(ms)) return 'T−--:--:--';
    var negative = ms < 0;
    var total = Math.floor(Math.abs(ms) / 1000);
    var days = Math.floor(total / 86400); total -= days * 86400;
    var hours = Math.floor(total / 3600); total -= hours * 3600;
    var mins = Math.floor(total / 60);
    var secs = total % 60;
    return (negative ? 'T+' : 'T−') + (days ? days + 'd ' : '') +
      pad(hours) + ':' + pad(mins) + ':' + pad(secs);
  }

  /* Friendly compact form of a time budget, e.g. 5400 -> "1 h 30 min". */
  function formatDuration(seconds) {
    var n = num(seconds);
    if (n === null || n < 0) return null;
    var total = Math.floor(n);
    var days = Math.floor(total / 86400); total -= days * 86400;
    var hours = Math.floor(total / 3600); total -= hours * 3600;
    var mins = Math.floor(total / 60);
    var secs = total % 60;
    var parts = [];
    if (days) parts.push(days + ' d');
    if (hours) parts.push(hours + ' h');
    if (mins) parts.push(mins + ' min');
    if (secs) parts.push(secs + ' s');
    return parts.length ? parts.join(' ') : '0 s';
  }

  /* Honest time display for one Part 2 stage. A live clock is shown only for
   * an active stage that carries a real target; every other state shows its
   * budget. Conditional stages are described in the shared stage rail note. */
  function stageTimeParts(e, state, nowMs) {
    var active = state === 'COUNTING' || state === 'DIVING';
    var hasTarget = !!e && e._targetMs !== null && e._targetMs !== undefined;
    if (active && hasTarget) {
      var now = (nowMs === null || nowMs === undefined) ? Date.now() : nowMs;
      var label = state === 'COUNTING' ? 'starts in' : 'time box left';
      var value = formatClock(e._targetMs - now);
      return { live: true, state: state, label: label, value: value, text: label + ' ' + value };
    }
    var budget = formatDuration(e && e.durationSeconds);
    var budgetValue = budget === null ? 'no time box' : budget;
    return {
      live: false, state: state, label: 'Budget',
      value: budgetValue, text: 'Budget ' + budgetValue
    };
  }

  function stageTimeHtml(e, state, nowMs) {
    var p = stageTimeParts(e, state, nowMs);
    var cls = 'stage-time' + (p.live ? ' stage-countdown is-' + p.state.toLowerCase() : '');
    var value = p.live
      ? '<span class="stage-time-value stage-clock" data-stage-clock="' +
        esc(e.id) + '">' + esc(p.value) + '</span>'
      : '<span class="stage-time-value">' + esc(p.value) + '</span>';
    return '<span class="' + cls + '" data-stage-time>' +
      '<span class="stage-time-label">' + esc(p.label) + '</span> ' + value + '</span>';
  }

  /* Part order for the public dive log: Part 1, then Part 1.5, then Part 2,
   * then Part 2.5, with unknown tracks last. Sorting is stable within a part. */
  function partRank(track) {
    var t = String(track || '');
    if (/Part\s*1\.5\b/i.test(t)) return 1;
    if (/Part\s*1\b/i.test(t)) return 0;
    if (/Part\s*2\.5\b/i.test(t)) return 3;
    if (/Part\s*2\b/i.test(t)) return 2;
    return 4;
  }

  function sortDiveLog(events) {
    return events
      .filter(function (e) { return e.state === 'SURFACED'; })
      .map(function (e, i) { return { e: e, i: i, rank: partRank(e.track) }; })
      .sort(function (a, b) { return a.rank - b.rank || a.i - b.i; })
      .map(function (x) { return x.e; });
  }

  /* Text for the large hero clock. An active dive with no timer is never shown
   * as STANDBY: it reads DIVING (or COUNTING) until a target exists. */
  function heroClockText(quiet, hero, remainingMs) {
    if (quiet) return 'DOCK QUIET';
    if (!hero) return 'T\u2212--:--:--';
    if (hero.state === 'STALE') return 'STALE';
    if (hero.state === 'SURFACED') return 'SURFACED';
    if (hero._targetMs === null || hero._targetMs === undefined) {
      if (hero.state === 'DIVING') return 'DIVING';
      if (hero.state === 'COUNTING') return 'COUNTING';
      return 'STANDBY';
    }
    return formatClock(remainingMs);
  }

  /* Current Part 2 stage for the headline strip: active stage first, then the
   * latest surfaced one, then the first queued stage. */
  function currentStageText(events) {
    var p2 = (events || []).filter(function (e) {
      return String(e.id || '').indexOf('p2-') === 0;
    });
    if (!p2.length) return 'Part 2, Stage 1';
    var diving = p2.filter(function (e) { return e.state === 'DIVING'; });
    var counting = p2.filter(function (e) { return e.state === 'COUNTING'; });
    var surfaced = p2.filter(function (e) { return e.state === 'SURFACED'; });
    var pick = diving[0] || counting[0] || surfaced[surfaced.length - 1] || p2[0];
    var m = /^Stage\s+(\d+)/i.exec(pick.label || '');
    return 'Part 2, Stage ' + (m ? m[1] : '1');
  }

  /* Delay before the next schedule poll. An explicit ?poll= value wins; a quiet
   * dock backs off, while an active dive or live target keeps the fast rate. */
  function nextPollDelay(events, config) {
    if (config && config.pollOverride) return config.pollMs;
    return dockQuiet(events || []) ? POLL_IDLE_MS : POLL_MS;
  }

  var STATE_ALIASES = {
    'QUEUED': 'QUEUED', 'PENDING': 'QUEUED', 'PREPARED': 'QUEUED',
    'PARKED': 'QUEUED', 'GROUNDED': 'QUEUED', 'STRIKER': 'QUEUED',
    'MANUAL': 'QUEUED', 'NOT READY': 'QUEUED', 'GATE RESET': 'QUEUED', 'HOLD': 'QUEUED',
    'COUNTING': 'COUNTING', 'GATE CLEAR': 'COUNTING', 'ARMED': 'COUNTING', 'READY': 'COUNTING',
    'DIVING': 'DIVING', 'IN FLIGHT': 'DIVING', 'LAUNCHED': 'DIVING', 'FLYING': 'DIVING',
    'SURFACED': 'SURFACED', 'LANDED': 'SURFACED', 'DONE': 'SURFACED', 'COMPLETE': 'SURFACED', 'PASSED': 'SURFACED',
    'STALE': 'STALE'
  };
  function normState(raw) {
    var key = String(raw == null ? '' : raw).trim().toUpperCase();
    return STATE_ALIASES[key] || 'QUEUED';
  }

  function normalizeEvent(raw) {
    var label = raw.label || raw.Label || raw.name || raw.Name || 'Unnamed dive';
    var state = normState(raw.state != null ? raw.state : raw.stateKind);
    var stale = raw.stale === true || state === 'STALE';
    return {
      id: String(raw.id || label).replace(/\s+/g, '-').toLowerCase(),
      label: String(label),
      track: String(raw.track || ''),
      state: stale ? 'STALE' : state,
      tMinusSeconds: num(raw.tMinusSeconds != null ? raw.tMinusSeconds : raw.remainingSeconds),
      target: raw.target || raw.targetTime || null,
      durationSeconds: num(raw.durationSeconds != null ? raw.durationSeconds : raw.plannedDurationSeconds),
      stale: stale,
      date: String(raw.date || raw.period || ''),
      outcome: String(raw.outcome || raw.verdict || ''),
      summary: String(raw.summary || ''),
      note: String(raw.note || raw.why || ''),
      featured: raw.featured === true
    };
  }

  /* Canonical document from schedule.json / embedded JSON / demo preview. */
  function fromCanonical(doc) {
    if (!doc || !Array.isArray(doc.events)) return null;
    var when = parseIsoTimestamp(doc.generatedAt);
    return {
      source: doc.source || 'dive-schedule',
      // An unparseable generatedAt is treated exactly like a missing one.
      generatedAt: when === null ? null : doc.generatedAt,
      announcement: doc.announcement || doc.callout || null,
      events: doc.events.map(normalizeEvent),
      goalProbability: doc.goalProbability || null,
      bestValidP90: doc.bestValidP90 || null,
      docTimeMs: when
    };
  }

  function parseDoc(doc) {
    return fromCanonical(doc);
  }

  function pillClassFor(state) {
    if (state === 'STALE') return 'st-stale';
    if (state === 'COUNTING') return 'st-counting';
    if (state === 'DIVING') return 'st-inflight';
    if (state === 'SURFACED') return 'st-landed';
    return '';
  }

  function stateClass(state) {
    var pill = pillClassFor(state);
    return 'status-pill' + (pill ? ' ' + pill : '');
  }

  function mastheadLabel(quiet, heroState) {
    if (quiet) return 'DOCK QUIET';
    if (heroState === 'DIVING') return 'DIVE IN PROGRESS';
    if (heroState === 'COUNTING') return 'COUNTING';
    if (heroState === 'SURFACED') return 'SURFACED';
    if (heroState === 'STALE') return 'STALE';
    return heroState ? String(heroState).toUpperCase() : 'QUEUED';
  }

  function remainingOf(e) {
    return e._targetMs === null || e._targetMs === undefined ? null : e._targetMs - Date.now();
  }

  function pickHero(events) {
    var diving = events.filter(function (e) { return e.state === 'DIVING'; });
    if (diving.length) return diving[0];
    var counting = events.filter(function (e) {
      return e.state === 'COUNTING' && remainingOf(e) !== null;
    });
    if (counting.length) {
      return counting.sort(function (a, b) { return remainingOf(a) - remainingOf(b); })[0];
    }
    var withTime = events.filter(function (e) {
      return remainingOf(e) !== null && e.state !== 'SURFACED';
    });
    if (withTime.length) {
      return withTime.sort(function (a, b) { return remainingOf(a) - remainingOf(b); })[0];
    }
    /* Quiet dock fallback: a curated featured item (if any) beats document order. */
    var featured = events.filter(function (e) { return e.featured === true; });
    if (featured.length) return featured[0];
    return events[0];
  }

  /* The dock is quiet when no dive is counting/diving and nothing has a live
   * target. Surfaced history and target-less queued items do not count. */
  function dockQuiet(events) {
    for (var i = 0; i < events.length; i++) {
      var e = events[i];
      if (e.state === 'COUNTING' || e.state === 'DIVING') return false;
      if (e.state !== 'SURFACED' && e.state !== 'STALE' && e._targetMs !== null && e._targetMs !== undefined) return false;
    }
    return true;
  }

  /* Only same-origin relative ./... file paths are allowed. No scheme, no
   * protocol-relative //, no backslash, and no .. path segments. */
  function safeFeed(value) {
    var raw = String(value == null ? '' : value).trim();
    var relative = raw.indexOf('./') === 0;
    if (!raw || !relative || raw.charAt(1) !== '/') return null;
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) return null;
    if (raw.indexOf('//') !== -1 || raw.indexOf('\\') !== -1) return null;
    var segs = raw.split('/');
    if (segs.length < 2) return null;
    for (var i = 1; i < segs.length; i++) {
      if (!segs[i] || segs[i] === '..') return null;
    }
    return raw;
  }

  function buildSyntheticDoc(kind) {
    var now = Date.now();
    var iso = function (offsetMs) { return new Date(now + offsetMs).toISOString(); };
    var events = [
      { id: 'p2-a37-image-audit', label: 'Stage 1: try Android 17 with FGO', track: 'Part 2: Digitalis', durationSeconds: 5400, state: 'QUEUED', note: 'Try the clean Android 17 (API 37) test device with the stock bridge; the 4 KB fallback reached a tutorial battle.' },
      { id: 'p2-digitalis-overlay', label: 'Stage 2: switch on Digitalis', track: 'Part 2: Digitalis', durationSeconds: 7200, state: 'QUEUED', note: 'Turn on the open-source Digitalis translator, verify pinned FGO install and reach-battle, and render a Bliss-seeded battle.', featured: true },
      { id: 'p2-frame-gate', label: 'Stage 3: measure battle frame times', track: 'Part 2: Digitalis', durationSeconds: 7200, state: 'QUEUED', note: 'Measure battle animation frames with the frozen sampler against the 60.2 ms baseline and the 33.3 ms goal. A preregistered protocol is drafted first and no countdown is shown while queued.' },
      { id: 'p25-reserved', label: 'Part 2.5: reserved (TBA)', track: 'Part 2.5', state: 'QUEUED', note: 'Reserved follow-on phase. No target set.' },
      { id: 'a3-smp8-smp6', label: 'Part 1 A3: core-count screening', track: 'Part 1: ZEROSAIL', state: 'SURFACED', date: '2026-12-14 to 2026-12-15', outcome: 'STOP at smp6, 6 CPUs kept', summary: '8 vs 6 CPUs: 6 stayed', note: 'Canonical numbers unchanged.' },
      { id: 'serein-a11-ab', label: 'Serein Android 11 comparison', track: 'Part 1.5: Serein', state: 'SURFACED', date: '2026-12-14', outcome: 'GATE FAIL / NO-CLAIM', summary: 'Gate fail, p90 about 50 ms', note: 'No gain. Track closed.' },
      { id: 'zs-smp6-abba', label: 'Part 1 core-count screen (4 vs 6 CPUs)', track: 'Part 1: ZEROSAIL', state: 'SURFACED', date: '2026-12-14', outcome: 'SCREENING PROMOTE smp6', summary: '4 vs 6 CPUs: 6 promoted', note: 'Screening promoted smp6 as the daily default.' },
      { id: 'zs-smp6-matched', label: 'Part 1 matched frame-time screen (6 vs 4 CPUs)', track: 'Part 1: ZEROSAIL', state: 'SURFACED', date: '2026-12-14', outcome: 'INCONCLUSIVE / HOLD', summary: '6 vs 4 CPUs: held for more data', note: 'Matched window was inconclusive. Canonical numbers held.' },
      { id: 'serein-win-whpx-screen', label: 'Serein native-Windows screening', track: 'Part 1.5: Serein', state: 'SURFACED', date: '2026-12-13', outcome: 'SCREENING FAIL, rendering blocker', summary: 'Rendering blocker before battle', note: 'Rendering blocker stopped the screen before any frame-time window.' },
      { id: 'serein-base-scout', label: 'Serein Android 11 baseline scout', track: 'Part 1.5: Serein', state: 'SURFACED', outcome: 'SCOUT ONLY, below repetition floors', summary: 'Tutorial battle only, below sample floor', note: 'One animation, below the repetition floors.' },
      { id: 'zs-baseline-scorecard', label: 'Part 1 baseline measurement', track: 'Part 1: ZEROSAIL', state: 'SURFACED', outcome: 'BASELINE RECORDED', summary: 'Baseline: p90 60.2 ms, score 45/100', note: 'Baseline recorded for later screens.' }
    ];
    var announcement = 'Demo preview only. No live feed was fetched. The selected state is shown for layout review.';
    if (kind === 'counting') {
      events[2].state = 'COUNTING';
      events[2].target = iso(90000);
      events[2].note = 'Demo: counting down from about 90 seconds. This is a preview, not a real dive.';
    } else if (kind === 'diving') {
      events[0].state = 'SURFACED';
      events[1].state = 'SURFACED';
      events[2].state = 'DIVING';
      events[2].target = iso(120000);
      events[2].durationSeconds = 7200;
      events[2].note = 'Demo: dive in progress. This is a preview, not a real measurement.';
    } else if (kind === 'surfaced') {
      events[0].state = 'SURFACED';
      events[1].state = 'SURFACED';
      events[2].state = 'SURFACED';
      events[2].note = 'Demo: dive finished. This is a preview, not a real result.';
    }
    return {
      schema: 'dive-schedule/v1',
      generatedAt: new Date(now).toISOString(),
      source: 'demo-preview',
      announcement: announcement,
      events: events
    };
  }

  /* ------------------------------------------------------------------ */
  /* Browser config                                                      */
  /* ------------------------------------------------------------------ */
  function resolveConfig() {
    var params = new URLSearchParams(window.location.search);
    var feedParam = params.get('feed');
    var dataFeed = el.root && el.root.getAttribute('data-feed');
    var feedParamOk = safeFeed(feedParam);
    var dataFeedOk = safeFeed(dataFeed);
    if ((feedParam && !feedParamOk) || (dataFeed && !dataFeedOk)) {
      console.warn('[ZEROSAIL] Invalid feed override ignored, using ' + DEFAULT_FEED);
    }
    var feed = feedParamOk || dataFeedOk || DEFAULT_FEED;

    var pollSec = parseInt(params.get('poll'), 10);
    var pollOverride = isFinite(pollSec) && pollSec > 0;
    if (!pollOverride) pollSec = POLL_MS / 1000;
    if (pollSec > MAX_POLL_SECONDS) pollSec = MAX_POLL_SECONDS;

    var demoRaw = String(params.get('demo') || '').toLowerCase();
    var demoKind = (demoRaw === 'counting' || demoRaw === 'diving' || demoRaw === 'surfaced')
      ? demoRaw : null;
    return {
      feed: feed,
      pollMs: pollSec * 1000,
      pollOverride: pollOverride,
      synthetic: demoKind !== null,
      demoKind: demoKind,
      demo: demoKind !== null || demoRaw === '1' || window.location.protocol === 'file:'
    };
  }

  /* ------------------------------------------------------------------ */
  /* Loading                                                             */
  /* ------------------------------------------------------------------ */
  function fetchJson(url) {
    var controller = (typeof AbortController === 'function') ? new AbortController() : null;
    var timer = null;
    var opts = { cache: 'no-store', headers: { 'Accept': 'application/json' } };
    if (controller) {
      opts.signal = controller.signal;
      timer = setTimeout(function () { controller.abort(); }, FETCH_TIMEOUT_MS);
    }
    return fetch(url, opts)
      .then(function (r) {
        if (!r.ok) throw new Error('HTTP ' + r.status);
        return r.json();
      })
      .then(function (doc) {
        if (timer) clearTimeout(timer);
        return doc;
      }, function (err) {
        if (timer) clearTimeout(timer);
        throw err; // caller falls back to the embedded schedule
      });
  }

  function embeddedDoc() {
    var node = document.getElementById('schedule-data');
    if (!node) throw new Error('No embedded schedule');
    return JSON.parse(node.textContent);
  }

  function setFreshness(kind) {
    freshnessKind = kind;
    if (kind === 'live') lastGoodMs = Date.now();
  }

  /* Absolute target resolution for one event: a valid ISO timestamp always
   * wins, and an invalid one never overrides a relative T-minus countdown. */
  function resolveTargetMs(event, anchorMs) {
    var t = parseIsoTimestamp(event.target);
    if (t !== null) return t;
    if (event.tMinusSeconds !== null) return anchorMs + event.tMinusSeconds * 1000;
    return null;
  }

  function apply(parsed, nextMode) {
    if (!parsed || !parsed.events.length) throw new Error('No events in schedule');
    current = parsed;
    mode = nextMode;
    // Absolute targets stay fixed. Relative T-minus values are anchored to the
    // document's generatedAt when present (so a live schedule polled every 5 s
    // does not reset the countdown), otherwise to the receive time.
    var now = Date.now();
    var anchor = parsed.docTimeMs !== null && parsed.docTimeMs !== undefined ? parsed.docTimeMs : now;
    current.events.forEach(function (e) {
      e._targetMs = resolveTargetMs(e, anchor);
    });
    // Synthetic previews carry no gauge fields; leave the canonical numbers alone.
    if (nextMode !== 'demo') updateGauges(current);
    if (nextMode === 'live') setFreshness('live');
    else if (nextMode === 'demo') setFreshness('demo');
    else setFreshness('embedded');
    renderFeed();
  }

  function load() {
    if (cfg.synthetic) {
      try {
        apply(parseDoc(buildSyntheticDoc(cfg.demoKind)), 'demo');
      } catch (e) { showError(e); }
      return Promise.resolve();
    }
    if (!cfg.demo) {
      return fetchJson(cfg.feed)
        .then(function (doc) {
          var parsed = parseDoc(doc);
          if (!parsed) throw new Error('Unrecognized schedule shape');
          apply(parsed, 'live');
        })
        .catch(function () { return loadFallback(); });
    }
    return loadFallback();
  }

  function loadFallback() {
    // 2) ./schedule.json over HTTP (if primary feed differed), 3) embedded JSON.
    if (window.location.protocol !== 'file:' && cfg.feed !== './schedule.json') {
      return fetchJson('./schedule.json')
        .then(function (doc) {
          var parsed = fromCanonical(doc);
          if (!parsed) throw new Error('Bad schedule.json');
          apply(parsed, 'live');
        })
        .catch(function () {
          try { apply(fromCanonical(embeddedDoc()), 'demo-embedded'); }
          catch (e2) { showError(e2); }
        });
    }
    try { apply(fromCanonical(embeddedDoc()), 'demo-embedded'); }
    catch (e) { showError(e); }
    return Promise.resolve();
  }

  function showError(err) {
    mode = 'error';
    setFreshness('delayed');
    if (el.mode) { el.mode.textContent = 'FEED ERROR'; el.mode.setAttribute('data-mode', 'error'); }
    if (el.kicker) el.kicker.textContent = 'DOCK QUIET';
    if (el.clock) el.clock.textContent = 'T−--:--:--';
    if (el.label) el.label.textContent = 'No schedule data';
    if (el.state) { el.state.textContent = 'STALE'; el.state.className = stateClass('STALE'); }
    if (el.note) el.note.textContent = String(err && err.message ? err.message : err);
    if (el.list) el.list.innerHTML = '';
    if (el.ticker) el.ticker.textContent = 'Dock quiet. No dive scheduled (feed unavailable).';
    if (el.endpoint) el.endpoint.textContent = cfg.feed;
    if (el.hint) el.hint.textContent = 'schedule feed unavailable, retrying automatically';
    if (el.mastheadState) el.mastheadState.textContent = 'FEED ERROR';
    renderUpdated();
    announce('error|feed', 'Schedule feed unavailable.');
  }

  /* ------------------------------------------------------------------ */
  /* Rendering (data / mode changes only)                                */
  /* ------------------------------------------------------------------ */
  function remainingText(e) {
    if (e.state === 'SURFACED') return 'SURFACED';
    if (e.state === 'STALE') return 'STALE';
    if (e._targetMs === null || e._targetMs === undefined) return 'STANDBY';
    return formatClock(e._targetMs - Date.now());
  }

  function findEvent(id) {
    var key = String(id == null ? '' : id).trim().toLowerCase();
    if (!current) return null;
    for (var i = 0; i < current.events.length; i++) {
      if (current.events[i].id === key) return current.events[i];
    }
    return null;
  }

  function rowFor(e, idx) {
    var hasTarget = !(e._targetMs === null || e._targetMs === undefined);
    var live = hasTarget && (e.state === 'COUNTING' || e.state === 'DIVING');
    var time = '';
    if (live) {
      var tClass = 'flight-tminus';
      if (e.state === 'STALE') tClass += ' tminus-stale';
      time = '<span class="' + tClass + '" data-idx="' + idx + '"><span>' +
        esc(remainingText(e)) + '</span></span>';
    }
    return '<li class="flight-row" role="row">' +
      '<span class="flight-label" role="cell">' + esc(e.label) + '</span>' +
      '<span class="flight-track" role="cell">' + esc(e.track || 'none') + '</span>' +
      '<span class="flight-state" role="cell"><span class="status-pill ' + pillClassFor(e.state) + '">' +
      esc(e.state) + '</span>' + time + '</span>' +
      '</li>';
  }

  function updateStageRail() {
    var nodes = document.querySelectorAll('#stage-list .stage-item[data-stage-id]');
    if (!nodes.length) return;
    for (var i = 0; i < nodes.length; i++) {
      var node = nodes[i];
      var ev = findEvent(node.getAttribute('data-stage-id'));
      var state = ev ? ev.state : 'QUEUED';
      var pill = pillClassFor(state);
      node.setAttribute('data-state', state);
      if (node.classList) {
        node.classList.toggle('is-complete', state === 'SURFACED');
        node.classList.toggle('is-active', state === 'DIVING' || state === 'COUNTING');
      }
      var slot = node.querySelector('.stage-state');
      if (slot) {
        slot.innerHTML = '<span class="status-pill ' + pill + '">' + esc(state) + '</span>' +
          stageTimeHtml(ev, state);
      }
    }
  }

  /* Pure markup helper for one surfaced dive. Kept separate from the DOM
   * renderer so node tests can check the richer dive-log fields directly. */
  function diveLogItemHtml(e) {
    var summary = e.summary
      ? '<p class="dive-log-summary">' + esc(e.summary) + '</p>'
      : '';
    var meta = '';
    if (e.date || e.outcome) {
      meta = '<p class="dive-log-meta">' +
        (e.date ? '<span class="dive-log-date">' + esc(e.date) + '</span>' : '') +
        (e.outcome ? '<span class="dive-log-outcome">' + esc(e.outcome) + '</span>' : '') +
        '</p>';
    }
    return '<li class="dive-log-item" data-state="SURFACED">' +
      '<div class="dive-log-head">' +
        '<span class="dive-log-track">' + esc(e.track || 'none') + '</span>' +
        '<span class="status-pill st-landed">SURFACED</span>' +
      '</div>' +
      summary +
      '<p class="dive-log-label">' + esc(e.label) + '</p>' +
      meta +
      '<p class="dive-log-note">' + esc(e.note || '') + '</p>' +
      '</li>';
  }

  function renderDiveLog() {
    var container = document.getElementById('dive-log-list');
    if (!container) return;
    var surfaced = sortDiveLog(current.events);
    if (!surfaced.length) {
      container.innerHTML = '<li class="dive-log-item"><p class="dive-log-note">No dives have surfaced yet.</p></li>';
      return;
    }
    container.innerHTML = surfaced.map(diveLogItemHtml).join('');
  }

  function announce(key, message) {
    var node = el.srAnnounce || document.getElementById('sr-announce');
    if (!node || lastAnnounceKey === key) return;
    lastAnnounceKey = key;
    node.textContent = message;
  }

  function announceState() {
    var quiet = dockQuiet(current.events);
    var hero = pickHero(current.events);
    var key = [hero.id, hero.state, quiet ? 'quiet' : 'active', mode,
      current.announcement || ''].join('|');
    var msg;
    if (mode === 'error') msg = 'Schedule feed unavailable.';
    else if (quiet) msg = 'Dock quiet. No dive scheduled.';
    else if (hero.state === 'DIVING') msg = 'Dive in progress: ' + hero.label + '.';
    else if (hero.state === 'COUNTING') msg = 'Next dive: ' + hero.label + '.';
    else if (hero.state === 'SURFACED') msg = 'Dive finished: ' + hero.label + '.';
    else if (hero.state === 'STALE') msg = 'Schedule data is stale.';
    else msg = 'Dive scheduled: ' + hero.label + '.';
    announce(key, msg);
  }

  function modeText() {
    if (mode === 'live') return 'LIVE FEED';
    if (mode === 'demo') return 'DEMO · ' + String(cfg.demoKind || '').toUpperCase();
    if (mode === 'demo-embedded') return 'OFFLINE · EMBEDDED';
    if (mode === 'error') return 'FEED ERROR';
    return 'INITIALIZING';
  }

  function hintText() {
    if (mode === 'demo') return 'demo preview only, no feed was fetched, gauge values are unchanged';
    if (mode === 'demo-embedded') return 'schedule feed unavailable - using embedded fallback';
    if (mode === 'error') return 'schedule feed unavailable, retrying automatically';
    if (cfg.pollOverride) {
      return 'schedule feed - checked every ' + (cfg.pollMs / 1000) +
        ' s while this tab is visible; hosted copies may lag';
    }
    return 'schedule feed - checked every ' + (POLL_MS / 1000) +
      ' s while a dive is active and every ' + (POLL_IDLE_MS / 1000) +
      ' s when idle; paused when this tab is hidden; hosted copies may lag';
  }

  function renderFeed() {
    if (!current) return;

    if (el.mode) {
      var modeLabel = modeText();
      if (el.mode.textContent !== modeLabel) el.mode.textContent = modeLabel;
      if (el.mode.getAttribute('data-mode') !== mode) el.mode.setAttribute('data-mode', mode);
    }
    if (el.endpoint) {
      var endpoint = (mode === 'demo') ? 'demo mode (no feed fetched)' : cfg.feed;
      if (el.endpoint.textContent !== endpoint) el.endpoint.textContent = endpoint;
    }
    if (el.hint) {
      var hint = hintText();
      if (el.hint.textContent !== hint) el.hint.textContent = hint;
    }
    renderUpdated();

    var quiet = dockQuiet(current.events);
    var hero = pickHero(current.events);
    if (el.mastheadState) setNodeText(el.mastheadState, mastheadLabel(quiet, hero.state));
    if (el.kicker) {
      setNodeText(el.kicker, quiet ? 'DOCK QUIET'
        : hero.state === 'DIVING' ? 'DIVE IN PROGRESS' : 'NEXT DIVE');
    }
    if (el.label) setNodeText(el.label, hero.label);
    if (el.track) setNodeText(el.track, hero.track || 'none');
    if (el.state) {
      setNodeText(el.state, hero.state);
      var nextClass = stateClass(hero.state);
      if (el.state.className !== nextClass) el.state.className = nextClass;
    }
    if (el.note) setNodeText(el.note, hero.note || 'No note supplied.');

    if (el.list) el.list.innerHTML = current.events.map(rowFor).join('');

    var ticker = current.announcement || (quiet
      ? 'Dock quiet. No dive scheduled. Countdown climbs to the dive number.'
      : 'Standing by for dive telemetry.');
    if (el.ticker) setNodeText(el.ticker, ticker);

    updateStageRail();
    renderDiveLog();
    syncHeadline();
    announceState();
    tickClocks(); // populate clock and row countdowns once after a full render
  }

  /* ------------------------------------------------------------------ */
  /* Clock tick (text only, no innerHTML)                                */
  /* ------------------------------------------------------------------ */
  /* Content freshness of the schedule document itself, from generatedAt.
   * Fetch time is a different fact and must never be shown as content
   * freshness. Returns null when generatedAt is missing or invalid. */
  function documentAgeText(generatedAt, nowMs) {
    var then = parseIsoTimestamp(generatedAt);
    if (then === null) return null;
    var now = (nowMs === null || nowMs === undefined) ? Date.now() : nowMs;
    var secs = Math.floor((now - then) / 1000);
    // A timestamp after "now" is clock skew or a bad document, never fresh
    // content: report it instead of clamping it to "just now".
    if (secs < 0) return 'timestamp ahead';
    if (secs < 60) return 'just now';
    var mins = Math.floor(secs / 60);
    if (mins < 60) return mins + ' min old';
    var hours = Math.floor(mins / 60);
    if (hours < 48) return hours + ' h old';
    return Math.floor(hours / 24) + ' d old';
  }

  /* Pure text and tooltip for the feed stamp. The visible text never shows
   * fetch time as content freshness; the tooltip keeps the last check time
   * even when the document has no generatedAt. */
  function updatedStamp(kind, generatedAt, lastCheckedMs, nowMs) {
    var now = (nowMs === null || nowMs === undefined) ? Date.now() : nowMs;
    // An invalid timestamp is treated exactly like a missing one everywhere,
    // and its raw value is never shown in the tooltip.
    var hasGeneratedAt = parseIsoTimestamp(generatedAt) !== null;
    var text;
    var stale = false;
    if (kind === 'demo') text = 'demo preview';
    else if (kind === 'embedded') text = 'offline copy';
    else if (kind === 'delayed') { text = 'update delayed'; stale = true; }
    else if (kind === 'live' && lastCheckedMs !== null) {
      var docAge = hasGeneratedAt ? documentAgeText(generatedAt, now) : null;
      if (docAge) text = 'schedule ' + docAge;
      else {
        var secs = Math.max(0, Math.floor((now - lastCheckedMs) / 1000));
        text = 'checked ' + secs + 's ago';
      }
    } else text = 'pending';
    var title = null;
    if (hasGeneratedAt) {
      var checked = (kind === 'live' && lastCheckedMs !== null)
        ? new Date(lastCheckedMs).toISOString() : 'not available';
      title = 'Schedule document generatedAt: ' + generatedAt +
        '; last checked ' + checked;
    } else if (kind === 'live' && lastCheckedMs !== null) {
      title = 'Schedule document has no valid generatedAt; last checked ' +
        new Date(lastCheckedMs).toISOString();
    }
    return { text: text, title: title, stale: stale };
  }

  function renderUpdated() {
    if (!el.updated) return;
    var stamp = updatedStamp(freshnessKind,
      current ? current.generatedAt : null,
      lastGoodMs,
      Date.now());
    if (el.updated.textContent !== stamp.text) el.updated.textContent = stamp.text;
    if (stamp.stale) el.updated.classList.add('is-stale');
    else el.updated.classList.remove('is-stale');
    if (stamp.title) el.updated.title = stamp.title;
    else el.updated.removeAttribute('title');
  }

  function tickClocks() {
    if (!current) return;
    var quiet = dockQuiet(current.events);
    var hero = pickHero(current.events);
    if (el.clock) {
      var remaining = (hero && hero._targetMs !== null && hero._targetMs !== undefined)
        ? hero._targetMs - Date.now() : null;
      var clockText = heroClockText(quiet, hero, remaining);
      if (el.clock.textContent !== clockText) el.clock.textContent = clockText;
    }
    if (el.list) {
      var rows = el.list.querySelectorAll('.flight-tminus[data-idx]');
      for (var i = 0; i < rows.length; i++) {
        var node = rows[i];
        var idx = parseInt(node.getAttribute('data-idx'), 10);
        var e = current.events[idx];
        var inner = node.getElementsByTagName('span')[0];
        if (e && inner) {
          var txt = remainingText(e);
          if (inner.textContent !== txt) inner.textContent = txt;
        }
      }
    }
    if (el.stageList) {
      var stageClocks = el.stageList.querySelectorAll('[data-stage-clock]');
      for (var j = 0; j < stageClocks.length; j++) {
        var cnode = stageClocks[j];
        var cev = findEvent(cnode.getAttribute('data-stage-clock'));
        if (!cev) continue;
        var ctxt = formatClock(remainingOf(cev));
        if (cnode.textContent !== ctxt) cnode.textContent = ctxt;
      }
    }
    renderUpdated();
  }

  /* ------------------------------------------------------------------ */
  /* Gauges: only sourced, evidenced feed fields may move canonical values */
  /* ------------------------------------------------------------------ */
  function hasSourceEvidence(obj) {
    return !!obj && typeof obj.source === 'string' && obj.source.trim() !== '' &&
      typeof obj.evidence === 'string' && obj.evidence.trim() !== '';
  }

  function updateGauges(doc) {
    var gp = doc.goalProbability;
    if (hasSourceEvidence(gp) && gp.point !== undefined) {
      var point = num(gp.point), low = num(gp.low), high = num(gp.high);
      if (point !== null) {
        setText('g-confidence-val', point + '%');
        var bar = document.getElementById('g-confidence-bar');
        if (bar) bar.style.width = Math.max(0, Math.min(100, point)) + '%';
      }
      if (low !== null && high !== null) setText('g-confidence-range', low + '-' + high + '%');
    }
    var p90 = doc.bestValidP90;
    if (hasSourceEvidence(p90) && p90.valueMs !== undefined) {
      var v = num(p90.valueMs);
      if (v !== null) {
        setText('g-p90-val', v + ' ms');
        var b = document.getElementById('g-p90-bar');
        if (b) b.style.width = Math.max(0, Math.min(100, v / 70 * 100)) + '%';
      }
      var t = num(p90.targetMs);
      if (t !== null) {
        setText('g-target-val', '\u2264 ' + t + ' ms');
        var tb = document.getElementById('g-target-bar');
        if (tb) tb.style.width = Math.max(0, Math.min(100, t / 70 * 100)) + '%';
      }
    }
    syncHeadline();
  }
  function setText(id, value) {
    var n = document.getElementById(id);
    if (n && n.textContent !== String(value)) n.textContent = String(value);
  }
  function setNodeText(node, value) {
    var text = String(value == null ? '' : value);
    if (node && node.textContent !== text) node.textContent = text;
  }
  /* The headline strip reads the same gauge nodes that updateGauges writes, so
   * baseline and target cannot drift from the gauges. The current stage comes
   * from the same schedule used by the stage rail. */
  function syncHeadline() {
    var base = document.getElementById('g-p90-val');
    var target = document.getElementById('g-target-val');
    setText('hero-baseline', base ? base.textContent : '60.2 ms');
    setText('hero-target', target ? target.textContent : '\u2264 33.3 ms');
    if (current) setText('hero-current', currentStageText(current.events));
  }

  /* ------------------------------------------------------------------ */
  /* Copy path buttons (delegated)                                       */
  /* ------------------------------------------------------------------ */
  function fallbackCopy(text, done) {
    var ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.position = 'fixed';
    ta.style.top = '-1000px';
    ta.style.left = '-1000px';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    var ok = false;
    try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
    document.body.removeChild(ta);
    done(ok);
  }

  function bindCopyButtons() {
    document.addEventListener('click', function (ev) {
      var target = ev && ev.target;
      var btn = target && target.closest
        ? target.closest('button.copy-btn[data-copy-target]') : null;
      if (!btn) return;
      var id = btn.getAttribute('data-copy-target');
      var node = id ? document.getElementById(id) : null;
      if (!node) return;
      var text = node.textContent;
      var original = btn.textContent;
      var done = function (ok) {
        if (ok) {
          btn.textContent = 'Copied';
          announce('copied|' + id + '|' + text, 'Copied: ' + text);
          setTimeout(function () { btn.textContent = original; }, 1500);
        } else {
          announce('copyfail|' + id, 'Copy failed. Select the text and copy it manually.');
        }
      };
      if (typeof navigator !== 'undefined' && navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(function () { done(true); }, function () {
          fallbackCopy(text, done);
        });
      } else {
        fallbackCopy(text, done);
      }
    });
  }

  /* ------------------------------------------------------------------ */
  /* Timer control                                                       */
  /* ------------------------------------------------------------------ */
  function stopTimers() {
    if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; }
    if (tickTimer !== null) { clearInterval(tickTimer); tickTimer = null; }
  }

  function scheduleNextPoll() {
    if (pollTimer !== null) { clearTimeout(pollTimer); pollTimer = null; }
    if (document.hidden) return;
    var delay = nextPollDelay(current ? current.events : [], cfg);
    pollTimer = setTimeout(function () {
      pollTimer = null;
      load().catch(function () {}).then(function () {
        if (!document.hidden) scheduleNextPoll();
      });
    }, delay);
  }

  function startTimers() {
    stopTimers(); // guard against duplicate timers on every visibility change
    if (document.hidden) return;
    scheduleNextPoll();
    tickTimer = setInterval(function () { try { tickClocks(); } catch (e) {} }, TICK_MS);
  }

  function boot() {
    el = {
      root: document.getElementById('countdown'),
      mode: document.getElementById('feed-mode'),
      updated: document.getElementById('feed-updated'),
      kicker: document.getElementById('hero-kicker'),
      clock: document.getElementById('hero-clock'),
      label: document.getElementById('hero-label'),
      track: document.getElementById('hero-track'),
      state: document.getElementById('hero-state'),
      note: document.getElementById('hero-note'),
      endpoint: document.getElementById('feed-endpoint'),
      hint: document.getElementById('feed-hint'),
      list: document.getElementById('flight-list'),
      stageList: document.getElementById('stage-list'),
      ticker: document.getElementById('ticker'),
      srAnnounce: document.getElementById('sr-announce'),
      mastheadState: document.getElementById('masthead-state')
    };
    cfg = resolveConfig();
    document.addEventListener('visibilitychange', function () {
      if (document.hidden) stopTimers();
      else {
        load().catch(function () {});
        startTimers();
      }
    });
    bindCopyButtons();
    load().catch(function () {});
    startTimers();
  }

  if (typeof document !== 'undefined') boot();

  /* Pure helpers for node test_app.js (browser path is unaffected). */
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = {
      esc: esc,
      num: num,
      formatClock: formatClock,
      formatDuration: formatDuration,
      stageTimeParts: stageTimeParts,
      stageTimeHtml: stageTimeHtml,
      normState: normState,
      normalizeEvent: normalizeEvent,
      fromCanonical: fromCanonical,
      parseDoc: parseDoc,
      pickHero: pickHero,
      dockQuiet: dockQuiet,
      mastheadLabel: mastheadLabel,
      safeFeed: safeFeed,
      pillClassFor: pillClassFor,
      stateClass: stateClass,
      partRank: partRank,
      sortDiveLog: sortDiveLog,
      diveLogItemHtml: diveLogItemHtml,
      rowFor: rowFor,
      heroClockText: heroClockText,
      currentStageText: currentStageText,
      parseIsoTimestamp: parseIsoTimestamp,
      resolveTargetMs: resolveTargetMs,
      documentAgeText: documentAgeText,
      updatedStamp: updatedStamp,
      nextPollDelay: nextPollDelay,
      buildSyntheticDoc: buildSyntheticDoc
    };
  }
})();
